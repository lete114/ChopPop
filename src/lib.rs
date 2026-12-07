//! ChopPop: breaking a block breaks the connected blocks of the same kind.
//!
//! The player's own break is left to vanilla when nothing else matches. Otherwise the mod finds
//! the whole connected family first, breaks every block through `PlayerRef::destroy_block` (so
//! the held tool, its wear, enchantments, statistics and player checks all apply), keeps the
//! drops of those breaks with `block_drops`, and sets the merged stacks back down at the block
//! the player mined.
//!
//! Nothing here is ore-specific: grass, torches, crops, leaves and every other registered block
//! take the same path. Variants that vanilla models as separate blocks but players see as one
//! kind (deepslate ores, wall/floor torches, signs, banners, heads and coral fans) are merged
//! through [`family_key`] when the player leaves variants on.
//!
//! The client preview in [`preview`] is a visual estimate only: it reuses the same searches on
//! the client's loaded chunks and draws a local high-contrast outline, bright where visible and
//! faint behind blocks. While the preview is shown, it also suppresses the vanilla target
//! outline for that block. The server still decides the actual chain, harvest checks, protection
//! and drops when the origin block is broken.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use mod_api::*;

mod harvest;
mod preview;
mod tree;

use tree::{
    DEFAULT_TREE_MAX_LOGS, MAX_TREE_MAX_LOGS, MIN_TREE_MAX_LOGS, TREE_MAX_LOGS_STEP, TreeLimits,
    TreeProbe, TreeResult, find_tree,
};

/// The mod id: settings live under this name, and it is the only id this mod reads.
const ID: &str = "lete114_chop_pop";
/// The most blocks one break may chain when the setting is missing, the origin included.
const DEFAULT_MAX_BLOCKS: usize = 64;
/// The Controls binding that turns chaining on while it is held.
const ACTIVATION_KEY: &str = "activate";
/// The optional serverbound play payload that carries the activation key's state.
const ACTIVATION_CHANNEL: &str = "lete114_chop_pop:activate";

/// What the player picked on this mod's page in Options > Mods.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Options {
    enabled: bool,
    /// Show a client-only outline of the chain range while aiming.
    preview: bool,
    /// 0: any block, 1: ores and logs, 2: ores only, 3: logs only.
    mode: u32,
    /// Merge the wall/floor and deepslate variants of one kind.
    variants: bool,
    /// 0: always, 1: only while the activation key is held.
    activation: u32,
    /// Only chain blocks the held item or a bare hand can actually harvest.
    require_harvest: bool,
    /// Keep one point on every held item with durability while chaining.
    durability_guard: bool,
    max_blocks: usize,
    tree_max_logs: usize,
}

fn is_tree_mode(mode: u32, log_tag: Option<bool>) -> bool {
    matches!(mode, 0 | 1 | 3) && log_tag == Some(true)
}

fn durability_guard_enabled(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("false" | "2"))
}

fn preview_enabled(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("false"))
}

fn normalized_durability_guard(raw: Option<&str>) -> Option<&'static str> {
    match raw.map(str::trim) {
        Some("0" | "1") => Some("true"),
        Some("2") => Some("false"),
        _ => None,
    }
}

fn normalize_durability_guard(host: &dyn Host) {
    let raw = host.setting(ID, "durability_guard");
    if let Some(value) = normalized_durability_guard(raw.as_deref()) {
        host.set_setting(ID, "durability_guard", value);
    }
}

fn options(host: &dyn Host) -> Options {
    normalize_durability_guard(host);
    let raw = |key: &str| host.setting(ID, key);
    let number = |key: &str| {
        raw(key)
            .and_then(|text| text.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    Options {
        enabled: raw("enabled").map_or(true, |text| text.trim() != "false"),
        preview: preview_enabled(raw("preview").as_deref()),
        mode: raw("blocks")
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .min(3),
        variants: raw("variants").map_or(true, |text| text.trim() != "false"),
        activation: raw("activation")
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(1)
            .min(1),
        require_harvest: raw("require_harvest").map_or(true, |text| text.trim() != "false"),
        durability_guard: durability_guard_enabled(raw("durability_guard").as_deref()),
        max_blocks: number("max_blocks").map_or(DEFAULT_MAX_BLOCKS, |value| {
            value.round().clamp(1.0, 256.0) as usize
        }),
        tree_max_logs: tree_max_logs(number("tree_max_logs")),
    }
}

fn tree_max_logs(raw: Option<f64>) -> usize {
    raw.map_or(DEFAULT_TREE_MAX_LOGS, |value| {
        value
            .round()
            .clamp(MIN_TREE_MAX_LOGS as f64, MAX_TREE_MAX_LOGS as f64) as usize
    })
}

/// The 6 faces, 12 edges and 8 corners: every position that touches another in 3D.
pub(crate) const NEIGHBOURS_26: [[i32; 3]; 26] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
    [1, 1, 0],
    [1, -1, 0],
    [-1, 1, 0],
    [-1, -1, 0],
    [1, 0, 1],
    [1, 0, -1],
    [-1, 0, 1],
    [-1, 0, -1],
    [0, 1, 1],
    [0, 1, -1],
    [0, -1, 1],
    [0, -1, -1],
    [1, 1, 1],
    [1, 1, -1],
    [1, -1, 1],
    [1, -1, -1],
    [-1, 1, 1],
    [-1, 1, -1],
    [-1, -1, 1],
    [-1, -1, -1],
];

#[derive(Default)]
struct ChainEverything {
    /// Set while the mod itself is breaking the chain; those breaks must run vanilla's way.
    busy: AtomicBool,
    /// The positions of the chain being broken, for `block_drops` to keep only their drops.
    vein: Mutex<Vec<[i32; 3]>>,
    /// The stacks and experience collected from the chain's own breaks.
    kept: Mutex<(Vec<ItemStack>, u32)>,
    /// The game's harvest answer for the block being tested, from `player_harvest_check`.
    harvest: Mutex<Option<bool>>,
    /// The position whose harvest answer is being tested, while the origin is broken.
    testing: Mutex<Option<[i32; 3]>>,
    /// Server: whether each client's activation key is held, by player UUID. A player with
    /// no entry has no modded client, so sneak (the default Shift binding) is the fallback.
    activation: Arc<Mutex<HashMap<u128, bool>>>,
    /// Client: whether the current server was told the key's initial state.
    activation_sent: AtomicBool,
    /// Client: the last key state sent to the current server.
    activation_down: AtomicBool,
    /// Client: the current chain outline, refreshed from the crosshair each tick.
    preview: Mutex<preview::PreviewCache>,
}

/// Receives the client's activation key state and remembers it per player.
struct ActivationHandler {
    states: Arc<Mutex<HashMap<u128, bool>>>,
}

impl IPayloadHandler for ActivationHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Some(&down) = payload.0.first() else {
            // A malformed one-byte channel is not worth failing the connection over.
            return Ok(());
        };
        let Ok(player) = context.player() else {
            // During a connection transition the player may not be placed yet; the client
            // will send again on the next state change, and sneak remains the fallback.
            return Ok(());
        };
        self.states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(player.uuid(), down != 0);
        Ok(())
    }
}

fn activation_channel() -> PayloadId {
    PayloadId(ACTIVATION_CHANNEL.to_owned())
}

/// Clears `busy` even if a break unwinds.
struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// The settings this mod registers, in page order.
fn settings() -> [SettingSpec; 9] {
    [
        SettingSpec::toggle("enabled", "lete114_chop_pop.setting.enabled", true)
            .tooltip("lete114_chop_pop.setting.enabled.tooltip"),
        SettingSpec::toggle("preview", "lete114_chop_pop.setting.preview", true)
            .tooltip("lete114_chop_pop.setting.preview.tooltip"),
        SettingSpec::choice(
            "blocks",
            "lete114_chop_pop.setting.blocks",
            [
                "lete114_chop_pop.setting.blocks.same",
                "lete114_chop_pop.setting.blocks.ores_and_logs",
                "lete114_chop_pop.setting.blocks.ores_only",
                "lete114_chop_pop.setting.blocks.logs_only",
            ],
            0,
        )
        .tooltip("lete114_chop_pop.setting.blocks.tooltip"),
        SettingSpec::toggle("variants", "lete114_chop_pop.setting.variants", true)
            .tooltip("lete114_chop_pop.setting.variants.tooltip"),
        SettingSpec::choice(
            "activation",
            "lete114_chop_pop.setting.activation",
            [
                "lete114_chop_pop.setting.activation.always",
                "lete114_chop_pop.setting.activation.key_held",
            ],
            1,
        )
        .tooltip("lete114_chop_pop.setting.activation.tooltip"),
        SettingSpec::toggle(
            "require_harvest",
            "lete114_chop_pop.setting.require_harvest",
            true,
        )
        .tooltip("lete114_chop_pop.setting.require_harvest.tooltip"),
        SettingSpec::toggle(
            "durability_guard",
            "lete114_chop_pop.setting.durability_guard",
            true,
        )
        .tooltip("lete114_chop_pop.setting.durability_guard.tooltip"),
        SettingSpec::range(
            "max_blocks",
            "lete114_chop_pop.setting.max_blocks",
            1.0,
            256.0,
            1.0,
            64.0,
        )
        .tooltip("lete114_chop_pop.setting.max_blocks.tooltip"),
        SettingSpec::range(
            "tree_max_logs",
            "lete114_chop_pop.setting.tree_max_logs",
            MIN_TREE_MAX_LOGS as f64,
            MAX_TREE_MAX_LOGS as f64,
            TREE_MAX_LOGS_STEP as f64,
            DEFAULT_TREE_MAX_LOGS as f64,
        )
        .tooltip("lete114_chop_pop.setting.tree_max_logs.tooltip"),
    ]
}

#[mod_api::sunrise_mod]
impl Hooks for ChainEverything {
    fn register(&self, registrar: &mut dyn Registrar, context: &RegistrationContext) {
        for setting in settings() {
            // A refused setting is reported at startup; nothing else to do here.
            let _ = registrar.register_setting(setting);
        }

        // The activation key is a normal Controls binding, so the player can rebind it there.
        // A dedicated server has no Controls screen; clients bring their own binding.
        if context.dist() == Dist::Client {
            registrar.register_key_mapping(
                KeyRegistration::new(ACTIVATION_KEY, "key.keyboard.left.shift")
                    .label("key.lete114_chop_pop.activate")
                    .category("Gameplay")
                    .context(KeyConflictContext::InGame),
            );
        }

        // An optional serverbound play payload tells the server whether our key is held.
        // A vanilla client never sends one, so the server falls back to sneak for it.
        registrar
            .payload_handlers()
            .registrar("1")
            .optional()
            .play_to_server(
                activation_channel(),
                Arc::new(ActivationHandler {
                    states: Arc::clone(&self.activation),
                }),
            );
    }

    // Last, so protection mods can cancel the player's break before we act on it.
    #[listener(priority = -1000)]
    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        // Our own breaks come through here too: let the game finish them normally.
        if self.busy.swap(true, Ordering::Relaxed) {
            return Flow::Continue;
        }
        let _busy = BusyGuard(&self.busy);

        let options = options(host);
        if !options.enabled {
            return Flow::Continue;
        }
        let Some(origin_state) = host.block_state_string(event.state) else {
            return Flow::Continue;
        };
        let origin_name = block_name(&origin_state);
        let origin_block = event.state.block();
        let tree = is_tree_mode(
            options.mode,
            host.block_in_tag(origin_block, "minecraft:logs"),
        );
        if !tree && !is_chainable(origin_name, options.mode) {
            return Flow::Continue;
        }
        let Some(player) = host.players().acting_player() else {
            return Flow::Continue;
        };
        if options.activation == 1 {
            let held = self
                .activation
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&player.uuid())
                .copied();
            // A modded client's key state wins; a vanilla client has no entry, so the
            // default Shift binding behaves like sneak.
            let sneaking = player.is_secondary_use_active(host) == Some(true);
            let active = held.unwrap_or(sneaking);
            if !active {
                return Flow::Continue;
            }
        }

        let origin = event.pos;
        let vein = if tree {
            let Some(level) = player.level(host) else {
                return Flow::Continue;
            };
            let result = {
                let mut probe = LevelProbe { host, level };
                find_tree(
                    &mut probe,
                    origin,
                    origin_block,
                    TreeLimits {
                        max_logs: options.tree_max_logs,
                    },
                )
            };
            if let Some(failure) = TreeFailure::from_result(&result) {
                tell_tree_failure(host, player, failure.message());
                return failure.flow();
            }
            let TreeResult::Complete(logs) = result else {
                unreachable!("a failure was handled above");
            };
            logs
        } else {
            find_vein(
                host,
                player,
                origin,
                origin_name,
                options.variants,
                options.max_blocks,
            )
        };
        if vein.len() < 2 {
            return Flow::Continue;
        }

        // Start from a clean slate in case an earlier break unwound halfway through.
        // The whole family is watched from the start, so a block that a neighbour update
        // pops during the origin's break still has its drops kept. Only the origin's
        // harvest answer is tested, to decide whether the held item can collect this kind.
        *self.vein.lock().unwrap_or_else(|e| e.into_inner()) = vein.clone();
        *self.testing.lock().unwrap_or_else(|e| e.into_inner()) = Some(origin);
        {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            kept.0.clear();
            kept.1 = 0;
        }
        *self.harvest.lock().unwrap_or_else(|e| e.into_inner()) = None;

        // Remember the tool before the origin's wear, so a tool that breaks on the origin
        // still stops the chain instead of leaving the rest to a bare hand.
        let original_tool = held_stack(host, player);

        // Break the origin ourselves first, so `player_harvest_check` has answered before
        // the chain is decided. The nested break sees `busy` and runs vanilla's way.
        let broke_origin = player.destroy_block(host, origin, false);
        *self.testing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if !broke_origin {
            // The game refused (protection, adventure rules, bedrock, air): nothing broke.
            // Stop the original break too, so a refusal from the nested break is not
            // overridden by the event that started this chain.
            self.vein.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.kept
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .clear();
            self.kept.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
            return Flow::Cancel;
        }

        let harvest = *self.harvest.lock().unwrap_or_else(|e| e.into_inner());
        let creative = player.is_creative(host).unwrap_or(false);
        if options.require_harvest && !creative && harvest == Some(false) {
            // The player may break this block but cannot collect it with what they hold
            // (stone by hand, iron ore with a wooden pickaxe). Stop after the one block;
            // any drops the game did roll still pop at the origin.
            self.vein.lock().unwrap_or_else(|e| e.into_inner()).clear();
            finish_chain(host, player, origin, &self.kept);
            return Flow::Cancel;
        }

        // A chain must never leave the player bare-handed halfway through. Protect the
        // held tool's last point when asked, and always stop once the tool breaks or is
        // swapped. Creative tools take no wear, so they need no guard.
        let guard = options.durability_guard;
        let guard_tool = !creative
            && original_tool
                .as_ref()
                .is_some_and(|stack| ItemResource::of(stack).damageable(host));

        // The origin can be collected: chain the rest, keeping every drop and point of
        // experience for the origin.
        for &pos in vein.iter().skip(1) {
            if guard_tool
                && stop_for_durability(host, player, original_tool.as_ref().unwrap(), guard)
            {
                break;
            }
            player.destroy_block(host, pos, false);
        }
        self.vein.lock().unwrap_or_else(|e| e.into_inner()).clear();
        finish_chain(host, player, origin, &self.kept);

        // The origin is already broken, by the first call.
        Flow::Cancel
    }

    fn block_drops(&self, _: &dyn LevelHost, event: &mut BlockDropsEvent<'_>) -> Flow {
        if !self.busy.load(Ordering::Relaxed) {
            return Flow::Continue;
        }
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        if self
            .vein
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&pos)
        {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            kept.0.extend(event.drops.drain(..).map(|drop| drop.stack));
            kept.1 += std::mem::take(&mut event.experience);
        }
        Flow::Continue
    }

    fn player_harvest_check(&self, host: HostSide<'_>, event: &mut PlayerHarvestCheckEvent) {
        // Only a server-side break starts a chain; the client's copy has none.
        if !matches!(host, HostSide::Server(_)) || !self.busy.load(Ordering::Relaxed) {
            return;
        }
        // Only the origin's answer matters; a block that a neighbour update pops during
        // the origin's break may be asked too, at its own position.
        if *self.testing.lock().unwrap_or_else(|e| e.into_inner()) == Some(event.pos) {
            *self.harvest.lock().unwrap_or_else(|e| e.into_inner()) = Some(event.can_harvest);
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        // Only while a world is open. Reset between connections so the next server is told
        // the key's state again, even when the key starts out released.
        if host.local_player().is_none() {
            self.activation_sent.store(false, Ordering::Relaxed);
            self.activation_down.store(false, Ordering::Relaxed);
            return;
        }

        let down = host.is_down(ID, ACTIVATION_KEY);
        let sent = self.activation_sent.load(Ordering::Relaxed);
        if sent && down == self.activation_down.load(Ordering::Relaxed) {
            return;
        }

        match host.send_payload_to_server(&activation_channel(), PayloadBytes(vec![u8::from(down)]))
        {
            Ok(_) => {
                self.activation_sent.store(true, Ordering::Relaxed);
                self.activation_down.store(down, Ordering::Relaxed);
            }
            Err(error) => {
                let retry = matches!(
                    error,
                    PayloadSendError::Backpressure
                        | PayloadSendError::NotNegotiated
                        | PayloadSendError::StaleEpoch
                        | PayloadSendError::Disconnected
                );
                if !retry {
                    // The peer cannot take this channel; stop retrying until the next world.
                    self.activation_sent.store(true, Ordering::Relaxed);
                    self.activation_down.store(down, Ordering::Relaxed);
                }
            }
        }
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
        preview::update(host, &self.preview);
    }

    fn submit_custom_geometry(
        &self,
        _: &dyn ClientHost,
        event: &mut SubmitCustomGeometryEvent<'_>,
    ) {
        preview::draw(event, &self.preview);
    }

    fn block_highlight(&self, _: &dyn ClientHost, event: &mut BlockHighlightEvent) -> Flow {
        if preview::hides_vanilla_highlight(&self.preview, event.pos) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, _: &mut PlayerLoggedInEvent<'_>) {
        // Normalize an old numeric durability_guard file before the settings page reads it.
        normalize_durability_guard(host);
    }

    fn player_logged_out(&self, _: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        // A returning player must send their key state again; never keep a stale one.
        self.activation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&event.player);
    }
}

/// Sets the collected drops and experience down at the block the player mined.
fn finish_chain(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    origin: [i32; 3],
    kept: &Mutex<(Vec<ItemStack>, u32)>,
) {
    let (stacks, experience) = std::mem::take(&mut *kept.lock().unwrap_or_else(|e| e.into_inner()));
    let Some(level) = player.level(host) else {
        return;
    };
    for stack in merge(host, stacks) {
        let _ = level.pop_resource(host, origin, stack);
    }
    let [x, y, z] = origin.map(|v| f64::from(v) + 0.5);
    level.award_experience(host, x, y, z, experience);
}

/// The stack in the player's main hand, or none for an empty hand or a stale player.
fn held_stack(host: &dyn Host, player: PlayerRef) -> Option<ItemStack> {
    host.living(player.entity())?.hand_item(host, Hand::Main)
}

/// The tool's effective damage left, or none when the stack is not damageable.
fn remaining_durability(host: &dyn Host, stack: &ItemStack) -> Option<u32> {
    let resource = ItemResource::of(stack);
    if !resource.damageable(host) {
        return None;
    }
    let max = resource
        .value(host, &ComponentId::new("minecraft:max_damage")?)
        .and_then(component_u32)
        .or_else(|| host.max_damage(stack.item()))?;
    Some(max.saturating_sub(stack.damage()))
}

/// Reads a numeric component that may be an int, a long or a double in the item report.
fn component_u32(value: Tag) -> Option<u32> {
    match value {
        Tag::Int(value) => u32::try_from(value).ok(),
        Tag::Long(value) => u32::try_from(value).ok(),
        Tag::Float(bits) => float_u32(f64::from(f32::from_bits(bits))),
        Tag::Double(bits) => float_u32(f64::from_bits(bits)),
        _ => None,
    }
}

fn float_u32(value: f64) -> Option<u32> {
    (value.is_finite() && value >= 0.0 && value <= f64::from(u32::MAX)).then_some(value as u32)
}

/// Whether the chain should stop before the next block to respect the durability guard.
///
/// A tool that disappeared or changed always stops the chain, even when the guard is off.
/// When `protect` is on, every damageable held item keeps its last point.
fn stop_for_durability(
    host: &dyn Host,
    player: PlayerRef,
    original: &ItemStack,
    protect: bool,
) -> bool {
    let Some(current) = held_stack(host, player) else {
        // The tool broke on the previous block; do not finish the chain bare-handed.
        return true;
    };
    if current.item() != original.item() {
        // The tool broke and something else took its place, or the player swapped it.
        return true;
    }
    let Some(remaining) = remaining_durability(host, &current) else {
        return false;
    };
    guard_should_stop(remaining, protect)
}

fn guard_should_stop(remaining: u32, protect: bool) -> bool {
    protect && remaining <= 1
}

/// The block name inside a `/setblock` string: `minecraft:oak_stairs[facing=east]` becomes
/// `minecraft:oak_stairs`.
fn block_name(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

/// A tree search that cannot produce a complete chain, and how the origin break should end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeFailure {
    TooLarge,
    Incomplete,
}

impl TreeFailure {
    fn from_result(result: &TreeResult) -> Option<Self> {
        match result {
            TreeResult::Complete(_) => None,
            TreeResult::TooLarge => Some(Self::TooLarge),
            TreeResult::Incomplete => Some(Self::Incomplete),
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::TooLarge => "lete114_chop_pop.message.tree_too_large",
            Self::Incomplete => "lete114_chop_pop.message.tree_incomplete",
        }
    }

    fn flow(self) -> Flow {
        match self {
            // Exceeding the cap only cancels the chain; the origin still breaks normally.
            Self::TooLarge => Flow::Continue,
            // An unloaded frontier means the tree cannot be verified, so leave the origin intact.
            Self::Incomplete => Flow::Cancel,
        }
    }
}

/// Sends one tree-search failure line to the player. A refused message must not break the game.
fn tell_tree_failure(host: &mut dyn ServerHost, player: PlayerRef, key: &str) {
    let _ = player.tell(host, Text::translate(key, Vec::new()));
}

/// Adapts the level reads to the pure tree search.
struct LevelProbe<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
}

impl TreeProbe for LevelProbe<'_> {
    type Block = BlockKey;

    fn is_loaded(&mut self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(self.host, pos)
    }

    fn block(&mut self, pos: [i32; 3]) -> Option<BlockKey> {
        self.level
            .block_state(self.host, pos)
            .map(|state| state.block())
    }
}

/// The level read used by the pure ordinary-block search.
trait VeinProbe {
    fn block_name(&mut self, pos: [i32; 3]) -> Option<String>;
}

impl VeinProbe for LevelProbe<'_> {
    fn block_name(&mut self, pos: [i32; 3]) -> Option<String> {
        let state = self.level.block_state(self.host, pos)?;
        self.host.block_state_string(state)
    }
}

/// The connected family starting at `origin`, the origin first, through touching faces, edges,
/// or corners.
fn find_vein(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    origin: [i32; 3],
    origin_name: &str,
    variants: bool,
    max_blocks: usize,
) -> Vec<[i32; 3]> {
    let Some(level) = player.level(host) else {
        return vec![origin];
    };
    let mut probe = LevelProbe { host, level };
    find_vein_from(&mut probe, origin, origin_name, variants, max_blocks)
}

/// The pure search behind [`find_vein`].
fn find_vein_from<P: VeinProbe>(
    probe: &mut P,
    origin: [i32; 3],
    origin_name: &str,
    variants: bool,
    max_blocks: usize,
) -> Vec<[i32; 3]> {
    let mut vein = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(origin);
    queue.push_back(origin);

    while let Some(pos) = queue.pop_front() {
        let Some(state_name) = probe.block_name(pos) else {
            continue;
        };
        let name = block_name(&state_name);
        if pos != origin && !same_family(origin_name, name, variants) {
            continue;
        }

        vein.push(pos);
        if vein.len() >= max_blocks {
            break;
        }

        for [dx, dy, dz] in NEIGHBOURS_26 {
            let next = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
            if seen.insert(next) {
                queue.push_back(next);
            }
        }
    }

    vein
}

/// Whether a break of a block named `name` may start a chain under `mode`.
fn is_chainable(name: &str, mode: u32) -> bool {
    // Any block: grass, torches, crops and everything else included.
    if mode == 0 {
        return true;
    }
    if mode == 3 {
        return false;
    }
    let path = split_name(name).1;
    let ore = path.ends_with("_ore") || path == "ancient_debris";
    if mode == 2 {
        return ore;
    }
    ore || path.ends_with("_log")
        || path.ends_with("_wood")
        || path.ends_with("_stem")
        || path.ends_with("_hyphae")
}

/// Whether `candidate` belongs to the same family as `origin`: the same block, or (with
/// `variants`) a variant players treat as the same kind.
fn same_family(origin: &str, candidate: &str, variants: bool) -> bool {
    if origin == candidate {
        return true;
    }
    if !variants {
        return false;
    }
    let (origin_ns, origin_path) = split_name(origin);
    let (candidate_ns, candidate_path) = split_name(candidate);
    origin_ns == candidate_ns && family_key(origin_path) == family_key(candidate_path)
}

fn split_name(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("minecraft", name))
}

/// The one key the blocks of a family share.
///
/// Vanilla models some one-item families as several blocks. Only the known wall/floor pairs are
/// folded, so `cobblestone_wall` is left alone while `oak_wall_sign` joins `oak_sign`.
fn family_key(path: &str) -> String {
    // Deepslate ores are the same ore in a different stone.
    if let Some(rest) = path.strip_prefix("deepslate_") {
        if rest.ends_with("_ore") {
            return rest.to_owned();
        }
    }
    if path == "wall_torch" {
        return "torch".to_owned();
    }
    for (wall, standing) in [
        ("_wall_hanging_sign", "_hanging_sign"),
        ("_wall_torch", "_torch"),
        ("_wall_sign", "_sign"),
        ("_wall_banner", "_banner"),
        ("_wall_head", "_head"),
        ("_wall_skull", "_skull"),
        ("_coral_wall_fan", "_coral_fan"),
    ] {
        if let Some(base) = path.strip_suffix(wall) {
            return format!("{base}{standing}");
        }
    }
    path.to_owned()
}

/// Fold each stack into the earlier ones it stacks with, up to the item's maximum.
#[cfg(test)]
mod tests {
    use super::*;

    struct FakeVein {
        blocks: HashMap<[i32; 3], &'static str>,
    }

    impl VeinProbe for FakeVein {
        fn block_name(&mut self, pos: [i32; 3]) -> Option<String> {
            self.blocks.get(&pos).map(|name| (*name).to_owned())
        }
    }

    #[test]
    fn tree_max_logs_defaults_and_clamps() {
        assert_eq!(tree_max_logs(None), 1024);
        assert_eq!(tree_max_logs(Some(0.0)), 16);
        assert_eq!(tree_max_logs(Some(15.0)), 16);
        assert_eq!(tree_max_logs(Some(1024.0)), 1024);
        assert_eq!(tree_max_logs(Some(2048.0)), 2048);
        assert_eq!(tree_max_logs(Some(4096.0)), 2048);
    }

    #[test]
    fn finds_edges_and_corners() {
        let mut blocks = HashMap::new();
        for pos in [[0, 0, 0], [0, 1, 1], [1, 0, 1], [1, 1, 1], [2, 0, 0]] {
            blocks.insert(pos, "minecraft:stone");
        }
        blocks.insert([1, 0, 0], "minecraft:dirt");
        let mut probe = FakeVein { blocks };

        let vein = find_vein_from(&mut probe, [0, 0, 0], "minecraft:stone", true, 64);

        let found: HashSet<_> = vein.into_iter().collect();
        assert_eq!(
            found,
            HashSet::from([[0, 0, 0], [0, 1, 1], [1, 0, 1], [1, 1, 1], [2, 0, 0],])
        );
        assert!(
            !found.contains(&[1, 0, 0]),
            "different block must not chain"
        );
    }

    #[test]
    fn chains_beyond_the_old_radius() {
        let mut blocks = HashMap::new();
        for x in 0..20 {
            blocks.insert([x, 0, 0], "minecraft:stone");
        }
        let mut probe = FakeVein { blocks };

        let vein = find_vein_from(&mut probe, [0, 0, 0], "minecraft:stone", true, 64);

        assert_eq!(vein.len(), 20);
    }

    #[test]
    fn max_blocks_still_caps_ordinary_chains() {
        let mut blocks = HashMap::new();
        for x in 0..10 {
            blocks.insert([x, 0, 0], "minecraft:stone");
        }
        let mut probe = FakeVein { blocks };

        let vein = find_vein_from(&mut probe, [0, 0, 0], "minecraft:stone", true, 4);

        assert_eq!(vein.len(), 4);
    }

    #[test]
    fn durability_guard_migrates_legacy_values() {
        assert!(durability_guard_enabled(None));
        assert!(durability_guard_enabled(Some("0")));
        assert!(durability_guard_enabled(Some("1")));
        assert!(durability_guard_enabled(Some("true")));
        assert!(durability_guard_enabled(Some("unknown")));
        assert!(!durability_guard_enabled(Some("2")));
        assert!(!durability_guard_enabled(Some("false")));
    }

    #[test]
    fn durability_guard_legacy_values_normalize_to_the_new_toggle() {
        assert_eq!(normalized_durability_guard(Some("0")), Some("true"));
        assert_eq!(normalized_durability_guard(Some("1")), Some("true"));
        assert_eq!(normalized_durability_guard(Some("2")), Some("false"));
        assert_eq!(normalized_durability_guard(None), None);
        assert_eq!(normalized_durability_guard(Some("true")), None);
        assert_eq!(normalized_durability_guard(Some("false")), None);
    }

    #[test]
    fn durability_guard_keeps_the_last_point_only_when_enabled() {
        assert!(guard_should_stop(0, true));
        assert!(guard_should_stop(1, true));
        assert!(!guard_should_stop(2, true));
        assert!(!guard_should_stop(0, false));
        assert!(!guard_should_stop(1, false));
    }

    #[test]
    fn tree_mode_uses_logs_in_same_and_ores_and_logs_modes() {
        assert!(is_tree_mode(0, Some(true)));
        assert!(is_tree_mode(1, Some(true)));
    }

    #[test]
    fn tree_mode_is_off_for_ores_only_and_non_logs() {
        assert!(!is_tree_mode(2, Some(true)));
        assert!(!is_tree_mode(1, Some(false)));
        assert!(!is_tree_mode(1, None));
    }

    #[test]
    fn logs_only_mode_uses_tree_search_and_rejects_non_logs() {
        assert!(is_tree_mode(3, Some(true)));
        assert!(!is_tree_mode(3, Some(false)));
        assert!(!is_tree_mode(3, None));

        assert!(!is_chainable("minecraft:oak_log", 3));
        assert!(!is_chainable("minecraft:iron_ore", 3));
        assert!(!is_chainable("minecraft:stone", 3));

        assert!(is_chainable("minecraft:oak_log", 1));
        assert!(is_chainable("minecraft:iron_ore", 2));
    }

    #[test]
    fn settings_offer_the_preview_and_chain_settings() {
        let keys: Vec<String> = settings().iter().map(|spec| spec.key.to_string()).collect();

        assert_eq!(
            keys,
            vec![
                "enabled".to_owned(),
                "preview".to_owned(),
                "blocks".to_owned(),
                "variants".to_owned(),
                "activation".to_owned(),
                "require_harvest".to_owned(),
                "durability_guard".to_owned(),
                "max_blocks".to_owned(),
                "tree_max_logs".to_owned(),
            ]
        );
    }

    #[test]
    fn preview_defaults_on_and_reads_false() {
        assert!(preview_enabled(None));
        assert!(preview_enabled(Some("true")));
        assert!(preview_enabled(Some("unknown")));
        assert!(!preview_enabled(Some("false")));
        assert!(!preview_enabled(Some(" false ")));
    }

    #[test]
    fn too_large_tree_lets_vanilla_break_the_origin() {
        let failure = TreeFailure::from_result(&TreeResult::TooLarge).unwrap();

        assert_eq!(failure.message(), "lete114_chop_pop.message.tree_too_large");
        assert_eq!(failure.flow(), Flow::Continue);
    }

    #[test]
    fn incomplete_tree_still_cancels_the_origin_break() {
        let failure = TreeFailure::from_result(&TreeResult::Incomplete).unwrap();

        assert_eq!(
            failure.message(),
            "lete114_chop_pop.message.tree_incomplete"
        );
        assert_eq!(failure.flow(), Flow::Cancel);
    }

    #[test]
    fn mod_identity_uses_chop_pop() {
        assert_eq!(ID, "lete114_chop_pop");
        assert_eq!(ACTIVATION_CHANNEL, "lete114_chop_pop:activate");
    }
}

fn merge(host: &dyn Host, stacks: Vec<ItemStack>) -> Vec<ItemStack> {
    let mut merged: Vec<ItemStack> = Vec::new();
    for stack in stacks {
        let mut rest = Some(stack);
        for slot in merged.iter_mut() {
            let Some(pending) = rest.take() else {
                break;
            };
            if !slot.is_stackable_with(&pending) {
                rest = Some(pending);
                continue;
            }
            let max = host.max_stack_size(pending.item()).unwrap_or(64);
            let room = max.saturating_sub(slot.count());
            if room == 0 {
                rest = Some(pending);
                continue;
            }
            let split = pending.split(room);
            if let Some(taken) = split.taken {
                let _ = slot.grow(taken.count());
            }
            rest = split.remainder;
        }
        if let Some(pending) = rest {
            merged.push(pending);
        }
    }
    merged
}
