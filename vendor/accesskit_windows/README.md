# AccessKit Windows adapter

This is the Windows adapter for [AccessKit](https://accesskit.dev/). It exposes an AccessKit accessibility tree through the UI Automation API.

## This copy

Version 0.35.2 from crates.io, with one change in `src/node.rs`: every element says which process it belongs to (`UIA_ProcessIdPropertyId`). Without it a screen reader says each typed letter twice. The licence files are the ones AccessKit names; the published crate comes without them.

It is put in place of the original by `[patch.crates-io]` in the `Cargo.toml` of this repository, and only while both have the same version. As soon as AccessKit says it itself, this folder and that line can go.
