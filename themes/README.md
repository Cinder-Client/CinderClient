# Themes

Cinder's built-in themes. Every `.json` here ships inside Cinder and shows under
**Built-in** on the Themes page.

## Adding a theme

1. Make it in Cinder's theme builder (Themes → *Create a theme*) and use
   *Copy as JSON*, or write the file by hand.
2. Save it here as `<id>.json`. The id is lowercase letters, digits and dashes,
   for example `night-owl.json`.
3. List it in `crates/cinder-core/src/themes/builtin.rs`, in the place you want
   it on the Themes page:

   ```rust
   builtin("night-owl", include_str!("../../../../themes/night-owl.json")),
   ```

4. Run `cargo test -p cinder-core`. It fails if a file here isn't listed (or the
   other way round), or if a theme has problems.

## What a built-in needs

- `name`, `author` and `description`.
- A `palette` with `tint` and `accent`. That recolours all of Discord, including
  colours Discord adds later. `strength` (0 to 1) is optional.
- `mode`: `"dark"` or `"light"`, whichever of Discord's themes it's made from.
- `areas` and `colors` are allowed on top of the palette. The format is in
  [docs/how-it-works.md](../docs/how-it-works.md).

```json
{
  "name": "Ember",
  "author": "Cinder",
  "description": "Warm charcoal and glowing orange, like coals in a fire.",
  "mode": "dark",
  "palette": { "tint": "#211915", "accent": "#ff6b2b", "strength": 0.9 }
}
```
