# ok_pak_common

What OpenKumite's pak builders share: the `PakBuilder` trait OpenKumite calls them by, their command line, and the few
types several games' logic uses (controller input, exact maths, how fighters of two games meet). No game's rules are here.

A builder reaches OpenKumite as a module, one `.builder` file with its code as WebAssembly (`src/module.rs` says how the
two talk):

```sh
sh build_module.sh ../ok_tobal2_pak_builder OUT      # OUT/tobal2.builder
```

A game's `version` and `data` say what becomes of paks made before:

- its logic changed: raise `version`. OpenKumite offers the update and gives the pak the new logic, without the disc.
- the logic needs resources older paks lack: raise `version` and `data`. The pak is made again from the disc.

OpenKumite's package manager offers the builders of the repositories in `builders.json`. A builder's release puts the
module on its branch `dist` too (`publish.sh`), by its SHA-256, with an index of the versions.
