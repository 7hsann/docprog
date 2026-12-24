# docprog

A desktop app for Linux Mint. It scans a project and writes a small map that an AI chat can read. The AI finds the functions it needs and asks for only those, so you do not upload all your code.

## Install

Needs a 64-bit PC with Linux Mint or a Debian-based system.

1. Download the `.deb` from [Releases](https://github.com/7hsann/docprog/releases).
2. In the download folder, run:

```bash
sudo apt install ./docprog_*.deb
```

Use `apt`, not `dpkg -i`, so the needed system packages are installed too. To update, install the newer `.deb` the same way.

## Use

1. Click the folder icon and pick your project.
2. Upload `.docprog/CONTEXT.md` to your AI chat.
3. Copy the AI's reply, then click the clipboard icon.
4. Check the list of found functions and click **copy**.
5. Paste the code back to the AI.

A function is found when the reply has its full address, such as `user::service::create_user`.

## Features

- Function list grouped by file, and a database table list
- Search, with a clear button
- Read-only code preview with copy
- Calls, callers and table use for each function
- Project notes and notes per function
- Watch mode (eye icon) with a notice of changed files
- Map size shown in KB
- **Open** in your default text editor. VS Code, VSCodium and `xed` jump to the line
- Checks GitHub for a new version at start (download icon)

## What it reads

| Language | In the map |
| --- | --- |
| Rust, PHP, JavaScript | Functions, types, call links, table use |
| SQL (MySQL) | Tables, columns, foreign keys |
| HTML, CSS | File names only |

## Files it writes

All in `<project>/.docprog/`. Your source files are never changed.

| File | Content |
| --- | --- |
| `CONTEXT.md` | The map to upload |
| `NOTES.md` | Project notes |
| `notes.json` | Notes per function |

## Limits

- A `?` in the map marks an uncertain link.
- SQL built from pieces can be missed.
- `<script>` inside `.php` or `.html`, and `.min.js` files, are not read.
- `.sql` files are read even when `.gitignore` lists them. Only the table structure goes in the map.

## Build from source

```bash
sudo apt install build-essential
cargo install cargo-deb
cargo deb
sudo apt install ./target/debian/docprog_*.deb
```

To run without installing: `cargo run`

## License

MIT
