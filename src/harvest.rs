//! Client-side prediction of vanilla's harvest answer.
//!
//! The preview asks whether the held item can collect the block it is aimed at, the same
//! question the server later asks through `player_harvest_check`. Vanilla answers it from the
//! block's `requiresCorrectToolForDrops` property and the item's `minecraft:tool` rules; this
//! module reproduces those rules from block tags and the item report so the preview does not
//! promise a chain the server will refuse.

use mod_api::*;

/// Blocks whose vanilla `requiresCorrectToolForDrops` is true even though they are not in
/// `#minecraft:mineable/pickaxe`.
const REQUIRED_OUTSIDE_PICKAXE: &[&str] = &[
    "minecraft:cobweb",
    "minecraft:snow",
    "minecraft:snow_block",
    "minecraft:command_block",
    "minecraft:chain_command_block",
    "minecraft:repeating_command_block",
    "minecraft:jigsaw",
    "minecraft:structure_block",
];

/// Pickaxe-mineable blocks that vanilla does not require a tool for. The tags cover the
/// families that share one entry; the names below cover the remaining singletons.
const TOOL_FREE_PICKAXE_TAGS: &[&str] = &[
    "minecraft:ice",
    "minecraft:shulker_boxes",
    "minecraft:doors",
    "minecraft:lanterns",
    "minecraft:copper_golem_statues",
    "minecraft:rails",
    "minecraft:buttons",
    "minecraft:pressure_plates",
];

const TOOL_FREE_PICKAXE_NAMES: &[&str] = &[
    "minecraft:amethyst_cluster",
    "minecraft:large_amethyst_bud",
    "minecraft:medium_amethyst_bud",
    "minecraft:small_amethyst_bud",
    "minecraft:bell",
    "minecraft:brewing_stand",
    "minecraft:conduit",
    "minecraft:crafter",
    "minecraft:ender_chest",
    "minecraft:heavy_core",
    "minecraft:packed_mud",
    "minecraft:piston",
    "minecraft:piston_head",
    "minecraft:sticky_piston",
    "minecraft:pointed_dripstone",
    "minecraft:sulfur_spike",
];

/// Whether vanilla makes `block` require a correct tool to drop.
pub(crate) fn requires_tool(block: &str, in_tag: &dyn Fn(&str) -> bool) -> bool {
    if REQUIRED_OUTSIDE_PICKAXE.contains(&block) {
        return true;
    }
    if !in_tag("minecraft:mineable/pickaxe") {
        return false;
    }
    if TOOL_FREE_PICKAXE_TAGS.iter().any(|tag| in_tag(tag)) {
        return false;
    }
    if block.starts_with("minecraft:infested_") || TOOL_FREE_PICKAXE_NAMES.contains(&block) {
        return false;
    }
    true
}

/// Whether the held item's own `minecraft:tool` rules say it is correct for `block`.
/// Rules are evaluated in order, as vanilla's `Tool.isCorrectForDrops` does; the first
/// matching rule decides, and a missing `correct_for_drops` means false.
pub(crate) fn tool_correct_for_drops(
    tool: &Tag,
    block: &str,
    in_tag: &dyn Fn(&str) -> bool,
) -> bool {
    let Some(Tag::List(rules)) = tool.get("rules") else {
        return false;
    };
    for rule in rules {
        let Tag::Compound(rule) = rule else {
            continue;
        };
        let Some(blocks) = rule.get(&"blocks".into()) else {
            continue;
        };
        if !holder_set_matches(blocks, block, in_tag) {
            continue;
        }
        return rule.get(&"correct_for_drops".into()).is_some_and(tag_true);
    }
    false
}

fn holder_set_matches(holder: &Tag, block: &str, in_tag: &dyn Fn(&str) -> bool) -> bool {
    match holder {
        Tag::String(id) => block_or_tag_matches(&id.to_string_lossy(), block, in_tag),
        Tag::List(ids) => ids.iter().any(|id| match id {
            Tag::String(id) => block_or_tag_matches(&id.to_string_lossy(), block, in_tag),
            _ => false,
        }),
        _ => false,
    }
}

fn block_or_tag_matches(id: &str, block: &str, in_tag: &dyn Fn(&str) -> bool) -> bool {
    match id.strip_prefix('#') {
        Some(tag) => in_tag(tag),
        None => id == block,
    }
}

fn tag_true(tag: &Tag) -> bool {
    match tag {
        Tag::Byte(value) => *value != 0,
        Tag::Short(value) => *value != 0,
        Tag::Int(value) => *value != 0,
        Tag::Long(value) => *value != 0,
        _ => false,
    }
}

/// Whether a held tool (or a bare hand when `tool` is none) can collect `block`.
pub(crate) fn can_harvest(tool: Option<&Tag>, block: &str, in_tag: &dyn Fn(&str) -> bool) -> bool {
    if !requires_tool(block, in_tag) {
        return true;
    }
    tool.is_some_and(|tool| tool_correct_for_drops(tool, block, in_tag))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn tags(names: &[&'static str]) -> impl Fn(&str) -> bool {
        let names: HashSet<&'static str> = names.iter().copied().collect();
        move |tag| names.contains(tag)
    }

    fn tool(rules: &[(&str, Option<bool>)]) -> Tag {
        Tag::compound([(
            "rules",
            Tag::List(
                rules
                    .iter()
                    .map(|(blocks, correct)| {
                        let mut rule = Compound::new();
                        rule.insert("blocks".into(), Tag::String((*blocks).into()));
                        if let Some(correct) = correct {
                            rule.insert("correct_for_drops".into(), Tag::Byte(i8::from(*correct)));
                        }
                        Tag::Compound(rule)
                    })
                    .collect(),
            ),
        )])
    }

    fn wooden_pickaxe() -> Tag {
        tool(&[
            ("#minecraft:incorrect_for_wooden_tool", Some(false)),
            ("#minecraft:mineable/pickaxe", Some(true)),
        ])
    }

    fn stone_pickaxe() -> Tag {
        tool(&[
            ("#minecraft:incorrect_for_stone_tool", Some(false)),
            ("#minecraft:mineable/pickaxe", Some(true)),
        ])
    }

    fn iron_shovel() -> Tag {
        tool(&[
            ("#minecraft:incorrect_for_iron_tool", Some(false)),
            ("#minecraft:mineable/shovel", Some(true)),
        ])
    }

    #[test]
    fn requires_tool_follows_vanilla_pickaxe_and_exception_rules() {
        assert!(!requires_tool("minecraft:dirt", &tags(&[])));
        assert!(requires_tool(
            "minecraft:stone",
            &tags(&["minecraft:mineable/pickaxe"])
        ));
        assert!(requires_tool(
            "minecraft:netherrack",
            &tags(&["minecraft:mineable/pickaxe"])
        ));
        assert!(!requires_tool(
            "minecraft:ice",
            &tags(&["minecraft:mineable/pickaxe", "minecraft:ice"])
        ));
        assert!(!requires_tool(
            "minecraft:shulker_box",
            &tags(&["minecraft:mineable/pickaxe", "minecraft:shulker_boxes"])
        ));
        assert!(!requires_tool(
            "minecraft:infested_stone",
            &tags(&["minecraft:mineable/pickaxe"])
        ));
        assert!(requires_tool("minecraft:snow", &tags(&[])));
        assert!(requires_tool("minecraft:cobweb", &tags(&[])));
    }

    #[test]
    fn tool_rules_match_tags_and_direct_blocks_in_order() {
        let in_tag = tags(&[
            "minecraft:incorrect_for_wooden_tool",
            "minecraft:mineable/pickaxe",
        ]);
        assert!(!tool_correct_for_drops(
            &wooden_pickaxe(),
            "minecraft:iron_ore",
            &in_tag
        ));
        assert!(tool_correct_for_drops(
            &stone_pickaxe(),
            "minecraft:iron_ore",
            &in_tag
        ));
        assert!(tool_correct_for_drops(
            &tool(&[("minecraft:cobweb", Some(true))]),
            "minecraft:cobweb",
            &tags(&[])
        ));
        assert!(!tool_correct_for_drops(
            &tool(&[("minecraft:cobweb", None)]),
            "minecraft:cobweb",
            &tags(&[])
        ));
        assert!(tool_correct_for_drops(
            &tool(&[("#tag:one", None), ("#tag:two", Some(true))]),
            "minecraft:stone",
            &tags(&["tag:two"])
        ));
    }

    #[test]
    fn hand_and_wrong_tools_cannot_harvest_required_blocks() {
        let stone_tags = tags(&["minecraft:mineable/pickaxe"]);
        assert!(!can_harvest(None, "minecraft:stone", &stone_tags));
        assert!(can_harvest(
            Some(&wooden_pickaxe()),
            "minecraft:stone",
            &stone_tags
        ));
        assert!(!can_harvest(
            Some(&wooden_pickaxe()),
            "minecraft:iron_ore",
            &tags(&[
                "minecraft:mineable/pickaxe",
                "minecraft:incorrect_for_wooden_tool",
            ])
        ));
        assert!(can_harvest(
            Some(&stone_pickaxe()),
            "minecraft:iron_ore",
            &tags(&[
                "minecraft:mineable/pickaxe",
                "minecraft:incorrect_for_wooden_tool",
            ])
        ));
        assert!(!can_harvest(None, "minecraft:netherrack", &stone_tags));
        assert!(!can_harvest(None, "minecraft:snow", &tags(&[])));
        assert!(can_harvest(
            Some(&iron_shovel()),
            "minecraft:snow",
            &tags(&["minecraft:mineable/shovel"])
        ));
    }

    #[test]
    fn blocks_without_a_tool_requirement_can_always_be_harvested() {
        assert!(can_harvest(None, "minecraft:dirt", &tags(&[])));
        assert!(can_harvest(
            Some(&wooden_pickaxe()),
            "minecraft:dirt",
            &tags(&[])
        ));
        assert!(can_harvest(
            None,
            "minecraft:ice",
            &tags(&["minecraft:mineable/pickaxe", "minecraft:ice"])
        ));
    }
}
