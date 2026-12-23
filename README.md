# docprog

A desktop app for Linux Mint. It scans a project and writes a small map that an AI chat can read. The AI finds the function it needs and asks for only that one, so you do not upload all your code.

## What it reads

| Language | In the map |
| --- | --- |
| Rust, PHP, JavaScript | Functions, types, call links, table use |
| SQL (MySQL) | Tables, columns, foreign keys |
| HTML, CSS | File names only |

## Build and install

```bash
sudo apt install build-essential
cargo install cargo-deb
cargo deb
sudo apt install ./target/debian/docprog_*.deb
```

To run without installing: `cargo run`

## Use

1. Press **Scan** and pick your project folder.
2. Search a function and click it to see calls, callers and tables.
3. Press **Open** to jump to the line in `xed`.
4. Upload `.docprog/CONTEXT.md` to your AI chat.

**Watch** rebuilds the map when files change. **Refresh** rebuilds it once.

## Files it writes

All in `<project>/.docprog/`. Your source files are never changed.

| File | Content |
| --- | --- |
| `CONTEXT.md` | The map to upload |
| `NOTES.md` | Project notes (**Live notes**) |
| `notes.json` | Notes per function |

## Limits

- A `?` in the map marks an uncertain link.
- SQL built from pieces can be missed.
- `<script>` inside `.php` or `.html`, and `.min.js` files, are not read.
- `.sql` files are read even when `.gitignore` lists them. Only the table structure goes in the map.

## License

MIT
