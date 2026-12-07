//! Client-only chain preview: the range outline while the player aims.
//!
//! The search reuses the server's ordinary and tree algorithms through a client `LevelProbe`,
//! then keeps only edges on the union boundary and merges collinear segments. Rendering submits
//! a depth-tested white core with a black contrast outline for visible edges, plus a faint
//! through-wall white line for occluded edges, from `submit_custom_geometry`. While that batch is
//! live for the targeted block, the client cancels the vanilla target outline so it cannot cover
//! the preview. This module never writes the world, creates entities or particles, or sends data;
//! only the aiming player sees the result.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mod_api::*;

use crate::tree::{TreeLimits, TreeProbe, TreeResult, find_tree};
use crate::{
    ACTIVATION_KEY, ID, Options, VeinProbe, block_name, find_vein_from, is_chainable, is_tree_mode,
    options,
};

use crate::harvest;

const PREVIEW_REFRESH_TICKS: u8 = 4;

const VISIBLE_CONTRAST_COLOR: u32 = 0x000000;
const VISIBLE_CONTRAST_ALPHA: f32 = 0.35;
const VISIBLE_CONTRAST_WIDTH: f32 = 6.0;
const VISIBLE_CORE_COLOR: u32 = 0xFFFFFF;
const VISIBLE_CORE_ALPHA: f32 = 0.95;
const VISIBLE_CORE_WIDTH: f32 = 2.5;
const OCCLUDED_CORE_COLOR: u32 = 0xFFFFFF;
const OCCLUDED_CORE_ALPHA: f32 = 0.20;
const OCCLUDED_CORE_WIDTH: f32 = 1.5;

/// A merged world-space edge between two block corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PreviewEdge {
    pub(crate) from: [i32; 3],
    pub(crate) to: [i32; 3],
}

/// Returns the merged boundary edges of the union of `positions`.
pub(crate) fn boundary_edges(positions: &[[i32; 3]]) -> Vec<PreviewEdge> {
    let solids: HashSet<[i32; 3]> = positions.iter().copied().collect();
    let mut unit_edges = HashSet::new();

    for &pos in positions {
        for axis in 0..3u8 {
            let (axis_index, first_axis, second_axis) = match axis {
                0 => (0, 1, 2),
                1 => (1, 0, 2),
                _ => (2, 0, 1),
            };
            let start = pos[axis_index];

            for first_side in 0..2 {
                for second_side in 0..2 {
                    let first = pos[first_axis] + first_side;
                    let second = pos[second_axis] + second_side;
                    let mut count = 0;
                    let mut first_solid = (0, 0);
                    let mut second_solid = (0, 0);

                    for first_offset in [-1, 0] {
                        for second_offset in [-1, 0] {
                            let mut neighbor = pos;
                            neighbor[first_axis] = first + first_offset;
                            neighbor[second_axis] = second + second_offset;
                            if solids.contains(&neighbor) {
                                match count {
                                    0 => first_solid = (first_offset, second_offset),
                                    1 => second_solid = (first_offset, second_offset),
                                    _ => {}
                                }
                                count += 1;
                            }
                        }
                    }

                    let keep = match count {
                        1 | 3 => true,
                        2 => first_solid.0 != second_solid.0 && first_solid.1 != second_solid.1,
                        _ => false,
                    };

                    if keep {
                        unit_edges.insert((axis, start, first, second));
                    }
                }
            }
        }
    }

    merge_edges(unit_edges)
}

fn merge_edges(unit_edges: HashSet<(u8, i32, i32, i32)>) -> Vec<PreviewEdge> {
    let mut groups: HashMap<(u8, i32, i32), Vec<i32>> = HashMap::new();
    for (axis, start, first, second) in unit_edges {
        groups.entry((axis, first, second)).or_default().push(start);
    }

    let mut edges = Vec::new();
    for ((axis, first, second), mut starts) in groups {
        starts.sort_unstable();
        starts.dedup();

        let mut run_start = starts[0];
        let mut previous = starts[0];
        for &start in &starts[1..] {
            if start == previous + 1 {
                previous = start;
            } else {
                push_edge(&mut edges, axis, first, second, run_start, previous + 1);
                run_start = start;
                previous = start;
            }
        }
        push_edge(&mut edges, axis, first, second, run_start, previous + 1);
    }

    edges.sort();
    edges
}

fn push_edge(
    edges: &mut Vec<PreviewEdge>,
    axis: u8,
    first: i32,
    second: i32,
    start: i32,
    end: i32,
) {
    let (from, to) = match axis {
        0 => ([start, first, second], [end, first, second]),
        1 => ([first, start, second], [first, end, second]),
        _ => ([first, second, start], [first, second, end]),
    };
    edges.push(PreviewEdge { from, to });
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PreviewKey {
    pos: [i32; 3],
    state: BlockState,
    options: Options,
}

#[derive(Default)]
pub(crate) struct PreviewCache {
    key: Option<PreviewKey>,
    edges: Arc<Vec<PreviewEdge>>,
    ticks_since_update: u8,
    /// Whether the last rendered frame actually submitted a preview batch.
    submitted: bool,
}

struct PreviewTarget {
    pos: [i32; 3],
    state: BlockState,
    origin_name: String,
    origin_block: BlockKey,
    tree: bool,
}

struct ClientLevelProbe<'a> {
    host: &'a dyn ClientHost,
    level: LevelRef,
}

impl TreeProbe for ClientLevelProbe<'_> {
    type Block = BlockKey;

    fn is_loaded(&mut self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(self.host, pos)
    }

    fn block(&mut self, pos: [i32; 3]) -> Option<Self::Block> {
        self.level
            .block_state(self.host, pos)
            .map(BlockState::block)
    }
}

impl VeinProbe for ClientLevelProbe<'_> {
    fn block_name(&mut self, pos: [i32; 3]) -> Option<String> {
        let state = self.level.block_state(self.host, pos)?;
        self.host.block_state_string(state)
    }
}

/// Refreshes the preview cache from the client's crosshair and the current settings.
pub(crate) fn update(host: &dyn ClientHost, cache: &Mutex<PreviewCache>) {
    let options = options(host);
    let Some(target) = active_target(host, options) else {
        clear(cache);
        return;
    };

    let key = PreviewKey {
        pos: target.pos,
        state: target.state,
        options,
    };
    {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.ticks_since_update = cache.ticks_since_update.saturating_add(1);
        if cache.key.as_ref() == Some(&key) && cache.ticks_since_update < PREVIEW_REFRESH_TICKS {
            return;
        }
        cache.ticks_since_update = 0;
    }

    let positions = chain_positions(host, &target, options);
    let edges = if positions.len() >= 2 {
        boundary_edges(&positions)
    } else {
        Vec::new()
    };

    let next_edges = Arc::new(edges);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    let same_key = cache.key == Some(key);
    cache.key = Some(key);
    cache.edges = next_edges;
    if !same_key || cache.edges.is_empty() {
        cache.submitted = false;
    }
}

fn clear(cache: &Mutex<PreviewCache>) {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.key = None;
    cache.edges = Arc::new(Vec::new());
    cache.ticks_since_update = 0;
    cache.submitted = false;
}

fn active_target(host: &dyn ClientHost, options: Options) -> Option<PreviewTarget> {
    if !options.enabled || !options.preview {
        return None;
    }
    let player = host.local_player()?;
    if host.observed_screen_id().is_some() {
        return None;
    }
    if options.activation == 1 && !host.is_down(ID, ACTIVATION_KEY) {
        return None;
    }

    let CrosshairTarget::Block { pos, state, .. } = host.crosshair_target()? else {
        return None;
    };
    let origin_state = host.block_state_string(state)?;
    let origin_name = block_name(&origin_state).to_owned();
    let origin_block = state.block();
    let tree = is_tree_mode(
        options.mode,
        host.block_in_tag(origin_block, "minecraft:logs"),
    );
    if !tree && !is_chainable(&origin_name, options.mode) {
        return None;
    }
    if options.require_harvest
        && !player.is_creative(host).unwrap_or(false)
        && !held_can_harvest(host, player, origin_block, &origin_name)
    {
        return None;
    }

    Some(PreviewTarget {
        pos: [pos.x, pos.y, pos.z],
        state,
        origin_name,
        origin_block,
        tree,
    })
}

/// Whether the local player's held item can collect `block`, matching the server's
/// `require_harvest` answer. A missing tool component is a bare hand.
fn held_can_harvest(host: &dyn ClientHost, player: PlayerRef, block: BlockKey, name: &str) -> bool {
    let in_tag = |tag: &str| host.block_in_tag(block, tag).unwrap_or(false);
    let Some(stack) = crate::held_stack(host, player) else {
        return harvest::can_harvest(None, name, &in_tag);
    };
    let tool = ComponentId::new("minecraft:tool")
        .and_then(|component| ItemResource::of(&stack).value(host, &component));
    harvest::can_harvest(tool.as_ref(), name, &in_tag)
}

fn chain_positions(
    host: &dyn ClientHost,
    target: &PreviewTarget,
    options: Options,
) -> Vec<[i32; 3]> {
    let Some(player) = host.local_player() else {
        return Vec::new();
    };
    let Some(level) = player.level(host) else {
        return Vec::new();
    };
    let mut probe = ClientLevelProbe { host, level };

    if target.tree {
        match find_tree(
            &mut probe,
            target.pos,
            target.origin_block,
            TreeLimits {
                max_logs: options.tree_max_logs,
            },
        ) {
            TreeResult::Complete(logs) => logs,
            TreeResult::TooLarge | TreeResult::Incomplete => Vec::new(),
        }
    } else {
        find_vein_from(
            &mut probe,
            target.pos,
            &target.origin_name,
            options.variants,
            options.max_blocks,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewLayers {
    None,
    VisibleOnly,
    VisibleAndOccluded,
    Full,
}

fn preview_layers(edge_count: usize, remaining: usize) -> PreviewLayers {
    if edge_count == 0 || edge_count > remaining {
        PreviewLayers::None
    } else if edge_count <= remaining / 3 {
        PreviewLayers::Full
    } else if edge_count <= remaining / 2 {
        PreviewLayers::VisibleAndOccluded
    } else {
        PreviewLayers::VisibleOnly
    }
}

fn suppresses_vanilla_highlight(key_pos: Option<[i32; 3]>, submitted: bool, pos: [i32; 3]) -> bool {
    submitted && key_pos == Some(pos)
}

/// Whether the client should cancel the vanilla outline for `pos`.
pub(crate) fn hides_vanilla_highlight(cache: &Mutex<PreviewCache>, pos: [i32; 3]) -> bool {
    let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    suppresses_vanilla_highlight(cache.key.map(|key| key.pos), cache.submitted, pos)
}

/// Draws the cached outline as a depth-tested white highlight with a faint
/// through-wall line for occluded edges.
pub(crate) fn draw(event: &mut SubmitCustomGeometryEvent<'_>, cache: &Mutex<PreviewCache>) {
    let (key, edges) = {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        (cache.key, cache.edges.clone())
    };
    if edges.is_empty() {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.key == key {
            cache.submitted = false;
        }
        return;
    }

    let usage = event.draw.usage();
    let remaining = usage.line_capacity.saturating_sub(usage.lines) as usize;
    let layers = preview_layers(edges.len(), remaining);
    let capacity = match layers {
        PreviewLayers::None => {
            let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.key == key {
                cache.submitted = false;
            }
            return;
        }
        PreviewLayers::VisibleOnly => edges.len(),
        PreviewLayers::VisibleAndOccluded => edges.len() * 2,
        PreviewLayers::Full => edges.len() * 3,
    };
    let mut lines = Vec::with_capacity(capacity);

    if layers == PreviewLayers::Full {
        let color = with_alpha(VISIBLE_CONTRAST_COLOR, VISIBLE_CONTRAST_ALPHA);
        for edge in edges.iter() {
            lines.push(world_line(
                *edge,
                color,
                VISIBLE_CONTRAST_WIDTH,
                WorldDepth::Tested,
            ));
        }
    }

    let core_color = with_alpha(VISIBLE_CORE_COLOR, VISIBLE_CORE_ALPHA);
    for edge in edges.iter() {
        lines.push(world_line(
            *edge,
            core_color,
            VISIBLE_CORE_WIDTH,
            WorldDepth::Tested,
        ));
    }

    if matches!(
        layers,
        PreviewLayers::Full | PreviewLayers::VisibleAndOccluded
    ) {
        let occluded_color = with_alpha(OCCLUDED_CORE_COLOR, OCCLUDED_CORE_ALPHA);
        for edge in edges.iter() {
            lines.push(world_line(
                *edge,
                occluded_color,
                OCCLUDED_CORE_WIDTH,
                WorldDepth::ThroughWalls,
            ));
        }
    }

    let submitted = event.draw.lines(&lines).is_ok();
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.key == key {
        cache.submitted = submitted;
    }
}

fn world_line(edge: PreviewEdge, color: u32, width: f32, depth: WorldDepth) -> WorldLine {
    WorldLine::new(point(edge.from), point(edge.to), color, width, depth)
}

fn point(pos: [i32; 3]) -> [f64; 3] {
    [pos[0] as f64, pos[1] as f64, pos[2] as f64]
}

fn with_alpha(rgb: u32, alpha: f32) -> u32 {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rgb & 0x00FF_FFFF) | (alpha << 24)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: [i32; 3], to: [i32; 3]) -> PreviewEdge {
        PreviewEdge { from, to }
    }

    fn slab_3x3() -> Vec<[i32; 3]> {
        let mut positions = Vec::new();
        for x in 0..3 {
            for z in 0..3 {
                positions.push([x, 0, z]);
            }
        }
        positions
    }

    #[test]
    fn empty_set_has_no_edges() {
        assert!(boundary_edges(&[]).is_empty());
    }

    #[test]
    fn single_cube_has_twelve_edges() {
        assert_eq!(boundary_edges(&[[0, 0, 0]]).len(), 12);
    }

    #[test]
    fn two_adjacent_cubes_form_one_box() {
        let edges = boundary_edges(&[[0, 0, 0], [1, 0, 0]]);

        assert_eq!(edges.len(), 12);
        assert!(edges.contains(&edge([0, 0, 0], [2, 0, 0])));
        assert!(edges.contains(&edge([0, 0, 1], [2, 0, 1])));
        assert!(edges.contains(&edge([0, 1, 0], [2, 1, 0])));
        assert!(edges.contains(&edge([0, 1, 1], [2, 1, 1])));
    }

    #[test]
    fn slab_has_outer_box_only() {
        let edges = boundary_edges(&slab_3x3());

        assert_eq!(edges.len(), 12);
        // An internal top-face grid edge along z at x = 1.
        assert!(!edges.contains(&edge([1, 1, 0], [1, 1, 1])));
        // An internal bottom-face grid edge along x at z = 1.
        assert!(!edges.contains(&edge([0, 0, 1], [1, 0, 1])));
    }

    #[test]
    fn long_line_merges_into_one_box() {
        let positions: Vec<_> = (0..5).map(|x| [x, 0, 0]).collect();
        let edges = boundary_edges(&positions);

        assert_eq!(edges.len(), 12);
        for (from, to) in [
            ([0, 0, 0], [5, 0, 0]),
            ([0, 0, 1], [5, 0, 1]),
            ([0, 1, 0], [5, 1, 0]),
            ([0, 1, 1], [5, 1, 1]),
        ] {
            assert!(edges.contains(&edge(from, to)));
        }
    }

    #[test]
    fn l_shape_keeps_concave_edge() {
        let edges = boundary_edges(&[[0, 0, 0], [1, 0, 0], [0, 0, 1]]);

        assert!(edges.contains(&edge([1, 0, 1], [1, 1, 1])));
    }

    #[test]
    fn diagonal_touch_keeps_shared_edge() {
        let edges = boundary_edges(&[[0, 0, 0], [1, 0, 1]]);

        assert!(edges.contains(&edge([1, 0, 1], [1, 1, 1])));
    }

    #[test]
    fn line_budget_prefers_full_then_visible_and_occluded_then_visible_only() {
        assert_eq!(preview_layers(10, 30), PreviewLayers::Full);
        assert_eq!(preview_layers(10, 29), PreviewLayers::VisibleAndOccluded);
        assert_eq!(preview_layers(10, 20), PreviewLayers::VisibleAndOccluded);
        assert_eq!(preview_layers(10, 19), PreviewLayers::VisibleOnly);
        assert_eq!(preview_layers(10, 10), PreviewLayers::VisibleOnly);
        assert_eq!(preview_layers(10, 9), PreviewLayers::None);
        assert_eq!(preview_layers(0, 100), PreviewLayers::None);
    }

    #[test]
    fn vanilla_highlight_is_suppressed_only_for_a_submitted_matching_target() {
        assert!(suppresses_vanilla_highlight(
            Some([1, 2, 3]),
            true,
            [1, 2, 3]
        ));
        assert!(!suppresses_vanilla_highlight(
            Some([1, 2, 3]),
            false,
            [1, 2, 3]
        ));
        assert!(!suppresses_vanilla_highlight(
            Some([1, 2, 3]),
            true,
            [1, 2, 4]
        ));
        assert!(!suppresses_vanilla_highlight(None, true, [1, 2, 3]));
    }
}
