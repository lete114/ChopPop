# ChopPop

[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Sunrise 26.3](https://img.shields.io/badge/Sunrise-26.3-6f42c1.svg)](https://playsunrise.net)
[![Version](https://img.shields.io/badge/version-0.1.0-blue.svg)](sunrise-mod.toml)

**Break one block. Pop the whole family.**

ChopPop is a Sunrise native mod that takes the block you just broke and clears every connected block of the same kind with it. Ores and logs are the obvious cases, but grass, flowers, crops, torches, glass, wool and plenty of other blocks go down the same path.

Every block in the chain is broken the way you broke the first one, so your tools, enchantments, drops, experience and protection mods all keep working. It just saves you the clicking.

**English** · [简体中文](README.zh-CN.md)

> 0.1.0 · Sunrise 26.3 · native Rust · client and server

## Screenshots

![The chain outline while the activation key is held](page/chain-preview.png)

## What it does

- Follows the block you broke through all 26 neighbours (faces, edges and corners) and collects matching blocks. There is no radius limit, only the block limit you set.
- Treats logs differently: they use a separate tree search, so diagonal trunks, acacia and big trees come down in one go.
- Keeps two separate limits, one for ordinary blocks and one for logs.
- Shows a preview while you hold the activation key, so you know what is about to go.
- Merges drops and experience at the block you broke, instead of scattering them across the whole chain.

## Installation

### Players

ChopPop is a Sunrise native mod, not a Java mod. Install it from the [Sunrise mod registry](https://playsunrise.net/mods) or unpack the released `.smod` into your instance, then turn it on in **Options > Mods**.

No Fabric, Forge or NeoForge involved.

A Sunrise client needs ChopPop too: the server refuses to let a client with different mods join. A vanilla Minecraft client is a different story. It can join a server running ChopPop, it just does not send the activation state, so the server falls back to the vanilla sneak key. The custom key and the preview need the client mod.

### From source

```sh
cargo sunrise-mod build
```

The first build downloads the pinned SDK into `.sunrise/sdk/`. Make sure `cargo-sunrise-mod` is on your `PATH` first: `~/.local/bin` on macOS and Linux, `%USERPROFILE%\.sunrise\bin` on Windows.

## Using it

1. Hold **Left Shift**, the default activation key.
2. Aim at the block you want to chain.
3. Break it.

The preview shows up while the key is held. You can rebind it in **Options > Controls > ChopPop activation key**, or switch **Activation** to **Always active** if you would rather every break chain without a key.

A few things worth knowing:

- Logs use the tree search; leaves are left to LeafPop or vanilla decay.
- The block you broke is always destroyed through the normal player path first. With **Check mining tier** on, the rest of the chain only goes ahead if you can actually collect the origin.
- The limits include the origin. Ordinary blocks and logs are counted separately.

## Settings

Open **Options > Mods > ChopPop > Config**.

| Setting | Default | Notes |
| --- | --- | --- |
| Enable chaining | On | Turn it off to break blocks exactly like vanilla. |
| Chain preview | On | Draws the chain while the activation key is held. Hidden when your held item cannot harvest the target and **Check mining tier** is on. |
| Chain scope | Any | Any / Ores and logs / Ores only / Logs only. |
| Merge variants | On | Treats deepslate ores, wall and floor torches and similar variants as one family. |
| Activation | Hold to activate | Hold the key while mining, or use **Always active**. The key itself is set in **Options > Controls**. |
| Check mining tier | On | Only chains blocks your held item or bare hand can harvest. Creative mode ignores this, and the preview follows the same rule. |
| Durability guard | On | Stops before a damageable item reaches its last point. A broken or swapped tool stops the chain too. |
| Maximum chain blocks | 64 | How many ordinary blocks one chain may break, including the origin. 1–256. |
| Maximum chain logs | 1024 | How many logs one tree chain may contain, including the origin. 16–2048, slider step 16. |

Settings are stored in `sunrise-mods/.sunrise-mod-data/lete114_chop_pop/`, one file per key. Dedicated servers do not have the settings screen, so edit the files there.

## Compatibility

- Sunrise 26.3, native mod API 0.2. Works in single-player and on servers.
- A Sunrise client must install ChopPop as well; the server rejects mismatched mods. A vanilla client can still join and chains by sneaking, as described above.
- The server has the final say. Protection mods and the server's own checks can cancel any block, and the client preview is only an estimate.
- Works with LeafPop: ChopPop breaks every log through the player break path, so LeafPop sees exactly what it would see from a hand break.

## How it behaves

- **Ordinary blocks:** the same block is followed through 26-neighbour connections. There is no radius limit; the configured maximum ends the chain.
- **Logs:** a separate tree search that only follows the exact same log type. Going over the log limit cancels the chain and lets the origin break normally; hitting an unloaded chunk cancels the whole chain and leaves the origin in place.
- **Drops and tools:** every chained block goes through the normal player break flow. Drops and experience are merged at the origin, while container contents drop where the container was. With the durability guard on, the chain stops before the tool breaks.
- **Variants:** with **Merge variants** on, deepslate ores, wall and floor torches, signs, banners, heads and coral fans count as one family.
- **Preview:** the client outline is only a prediction. The server decides what actually breaks.
- **Leaves:** ChopPop never chains leaves.

## Limitations

- Tree mode has no idea which tree a log belongs to. Touching trees, mixed species and log structures you built can produce chains you did not expect.
- Container contents stay where the container was instead of piling up at the origin.
- A gap in a log structure stops the tree search; it does not bridge across air.
- The preview can overstate the result. Protection mods, adventure rules or unloaded chunks can make the real chain shorter.

## Development

You need Sunrise 26.3, Rust 1.95+ and the Sunrise mod tool.

```sh
cargo sunrise-mod build
cargo test
cargo fmt -- --check
```

The first build fetches the pinned SDK. The mod's logic is in `src/`, language files are under `assets/lete114_chop_pop/lang/`, and the manifest with the build pin is `sunrise-mod.toml`. Unit tests do not start the game.

## Contributing

Issues and pull requests are welcome. Run `cargo test` and `cargo fmt -- --check` before opening a PR, and update both language files and both READMEs when player-facing behaviour changes.

## License

MIT. See [LICENSE](LICENSE).

## Disclaimer

ChopPop is an independent Sunrise implementation. It is not affiliated with Portablejim's VeinMiner, FTB Ultimine or their authors, and it does not include any of their code or assets.

Minecraft is a trademark of Mojang Studios. This project is not associated with Mojang or Microsoft.