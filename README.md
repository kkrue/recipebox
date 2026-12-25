# Recipe Box

A recipe manager you don't have to type into.

Most recipe apps are a front end to a database: every ingredient goes in a field, and an ingredient the app doesn't know has to be added to a table first. Recipe Box works the other way around. Drop in whatever you have (a Word file from 1998, a PDF, a web address, a photo of a handwritten card, a scanned cookbook page) and an AI reads it and turns it into a clean, standard recipe card. Ingredients and steps stay plain text, the way recipes are written and read; the structure the app needs (ingredient names, unit conversions, shopping-list totals) is worked out from that text when it's needed.

The guiding rule: **the app does it, and you fix it if you have to.** It makes its best guess at everything and never stops to ask, except before something hard to undo.

## Features

- **Reads almost anything:** Word (.doc, including Word 6/95, and .docx), PDF, RTF, OpenDocument, HTML, plain text, web pages (schema.org recipe data where the site has it), and photos or scans (JPEG, PNG, WebP). PDFs printed from a browser keep their photo, and their web address becomes the source.
- **One standard card:** title, one-line description, facts bar (oven, time, servings), grouped ingredients, numbered steps, notes, category and cuisine.
- **Open cookbooks:** lay the open book on the scanner, scan it, turn the book around, scan it again, and drop both files in together. Recipe Box sees they're the same spread and makes two flat pages of them, without the shadow at the fold or the lamp's glare. One scan works too. Other scans and photos are left as they are.
- **Scanning:** scan straight from a network scanner that speaks eSCL (AirScan). On Windows, scanners with a Windows driver work too, USB ones included. Not every scanner will, so it's off until you turn it on in Settings.
- **Several recipes in one document:** when a file, page or scan holds more than one, Recipe Box asks whether to make separate recipes, keep only some, or leave them together. Re-run AI asks again if you change your mind.
- **Step-by-step photos:** on a scanned cookbook page, the photos are found and cut out without AI, then matched to their steps by reading the text printed beside each one. They appear under their steps on screen and in the PDF.
- **Instant, queued processing:** adding returns at once; a background worker reads recipes one at a time, and the queue survives restarts.
- **Choice of AI:** a local model through [Ollama](https://ollama.com) or any OpenAI-compatible local server (LM Studio, llama.cpp, mlx-lm), free and private; or Google Gemini, Anthropic Claude or OpenAI ChatGPT (online, a fraction of a cent per recipe). Without any AI, a built-in parser still brings recipes in, ready for **Re-run AI** later.
- **Metric / US on the fly:** weights, liquids, oven temperatures and pan sizes convert, including amounts written inside sentences; dry ingredients measured by volume are left alone. The choice is remembered per recipe.
- **Groups and a shopping list:** an ingredient list per group (deduplicated, totaled, in either unit system), and one shopping list fed by right-clicking any ingredient.
- **Duplicate detection** before adding: same file (by fingerprint), same web address, or nearly the same text.
- **PDF export** of recipe cards, ingredient lists and the shopping list, with or without photos.
- **Recipe files** to move recipes between computers, including a round trip that lets a computer with an AI process recipes for one without.
- **Database of your choice:** a local SQLite file by default, or a database server so several computers can share the same recipes. PostgreSQL is used and tested; MySQL and MariaDB are there but untested. A server is yours to set up and look after.
- **Optional web viewer:** a small read-only PHP site that shows the recipes from a PostgreSQL server on any phone, tablet or computer, with search, Metric/US, step photos, check-off lists and keep-the-screen-on for cooking. Recipe Box doesn't need it; it's there if you find it useful.
- **Secrets stay local:** API keys and the database password live in the system password store (macOS Keychain, Windows Credential Manager, Linux Secret Service), never in the database, the settings file or exported recipe files.

The user guide, also shown in the app under **Help**, is in [docs/USER_GUIDE.md](docs/USER_GUIDE.md).

## Platforms

Recipe Box is a native desktop app written in Rust with [egui](https://github.com/emilk/egui). It runs on macOS and on Windows 10 and 11 (64-bit). The code is cross-platform, and Linux builds should work but aren't packaged yet.

## Building

You need a recent stable Rust toolchain ([rustup](https://rustup.rs)).

**macOS app:**

```sh
./make-app.sh
```

builds `Recipe Box.app` (with its icon) and installs it in `/Applications`. The first build takes a few minutes.

*Signing.* macOS remembers a Keychain "Always Allow" for one particular app signature. An ad-hoc signed build gets a new signature every time it's rebuilt, so the Keychain asks again after every build. To stop that, make a self-signed code-signing certificate named **Recipe Box Developer** once. Use Keychain Access → Certificate Assistant → Create a Certificate…, with Identity Type *Self Signed Root* and Certificate Type *Code Signing*. `make-app.sh` uses that certificate when it finds it.

**Windows, built on a Mac:**

```sh
rustup target add x86_64-pc-windows-gnu     # once
brew install mingw-w64 makensis             # once
./make-windows.sh
```

This makes `build/windows/Recipe Box.exe`, a single self-contained program, and `build/windows/Recipe Box Setup <version>.exe`, an installer. The installer asks whether to install for everyone who uses the computer (into Program Files, with an administrator's approval) or just for the current user. It adds Start menu and desktop shortcuts and can be removed from Settings → Apps. Each person's recipes are their own. Recipes are kept in `%APPDATA%\Recipe Box` and are left alone when Recipe Box is updated or uninstalled.

The Windows build can also be made on Windows itself with `cargo build --release` (MSVC or GNU toolchain).

**Releasing a new version.** Copies of Recipe Box update themselves from this repository's GitHub releases. When one starts and finds a newer release, it asks once ("Update Now" / "Not Now"). Then it downloads the new version, checks its SHA-256 fingerprint, swaps it in and restarts, with no installer to click through. "Not Now" asks again the next day. To publish:

1. Raise `version` in `Cargo.toml`, then commit and push.
2. Run `./make-release.sh "What's new"` on a Mac with `gh` signed in.

The script builds both versions and creates the release `v<version>`. It holds `Recipe-Box-mac.zip` and `Recipe-Box-windows.exe` (what the updater downloads), the installer for new users, and `checksums.txt`. The repository must be public for the updater to see releases. It's set in `src/update.rs`. Builds run from a `target/` folder never look for updates, and setting `RECIPEBOX_NO_UPDATE` turns the check off. `recipebox --update` updates from the command line.

On Windows, an "everyone" install lets ordinary users change the Recipe Box folder in Program Files, so updates don't need an administrator.

**Any platform, plain binary:**

```sh
cargo build --release
./target/release/recipebox
```

Linux needs the usual development packages for a desktop app (X11 or Wayland, and D-Bus for the keyring).

## Setting up the AI

Open **Settings → AI** and pick one:

- **Ollama on this computer:** install [Ollama](https://ollama.com) and a model that reads text; a model that also reads images (a "vision" model) is needed for photos and scans. Recipe Box lists the installed models and picks sensible defaults, preferring recent Qwen and Gemma vision models. Thinking is switched off for models that support it, since it only slows recipe reading.
- **Another AI server:** any server with the OpenAI-style API, such as [LM Studio](https://lmstudio.ai), llama.cpp's `llama-server` or `mlx_lm.server`. Recipe Box asks for structured JSON and falls back to plain JSON mode on servers that don't support schemas. This is also the way to run models too large for Ollama's default builds on a given machine, such as Qwen 4 on a 24 GB Mac via llama.cpp with its n-gram table kept on the SSD.
- **Google Gemini:** an API key from [Google AI Studio](https://aistudio.google.com/apikey).
- **Anthropic Claude:** an API key from the [Claude Console](https://platform.claude.com/).
- **OpenAI ChatGPT:** an API key from [platform.openai.com/api-keys](https://platform.openai.com/api-keys).

With a cloud provider, Recipe Box checks the key, lists the models it can use, and picks a fast, inexpensive one. A typical recipe costs a penny or less. Busy or rate-limited requests are retried automatically.

## Optional web viewer

Recipe Box runs fine on its own. If you'd like your recipes in a browser too, for example on a phone or a kitchen tablet, `web/` has a read-only viewer. It's plain PHP, served by the web server you already run (Nginx or Apache), and reads the recipes from a PostgreSQL server that Recipe Box uses as its database.

[web/README.md](web/README.md) covers setting up the database and the viewer. `web/setup-debian.sh` does the database part on Debian, Ubuntu or Raspberry Pi OS. Setting up and troubleshooting your own server is up to you: there are too many combinations of systems, databases and web servers for this project to support them all.

## Where things are kept

| What | Where |
|---|---|
| Recipes, photos, groups, shopping list | `recipes.db` in the app's data folder (or your database server) |
| Settings | `recipebox.toml` in the app's data folder |
| API keys, database password | the system password store |

The data folder is `~/Library/Application Support/Recipe Box` on macOS, `%APPDATA%\Recipe Box` on Windows, and `~/.local/share/Recipe Box` on Linux. Set `RECIPEBOX_DATA` to use another folder.

Original documents are kept only until a recipe has been processed; after that, the extracted text is all that's needed (Re-run AI works from it), so storage stays small. Photos are stored as JPEG, at most 1600 pixels on a side.

## Command line

The app binary also has a few command-line tools, handy for scripting and testing:

```sh
recipebox --export FILE               # save every recipe to a recipe file
recipebox --import FILE               # merge a recipe file into this box
recipebox --process IN OUT            # process someone's recipe file with this computer's AI
recipebox --add FILE                  # add one file, wait for it, report what was made
recipebox --pdf RECIPE_ID OUT.pdf     # export one recipe card
recipebox --check-duplicate FILE      # say whether a file looks like a recipe already in the box
recipebox --scan-photos PAGE OUTDIR   # find the photos on a scanned page (no AI, no database)
recipebox --extract FILE...           # print the text Recipe Box reads from files
recipebox --check-keychain            # say where API keys are stored on this computer
```

## Project layout

```
src/main.rs      start-up, single-instance lock, command-line tools
build.rs         Windows only: the program's icon, version details and manifest
src/gui.rs       the egui interface, including Help (which shows docs/USER_GUIDE.md)
src/engine.rs    the processing queue, settings, AI status, recipe files
src/db.rs        storage (SQLite, PostgreSQL, MySQL)
src/startup.rs   runs before the window opens: database upgrades, backup and restore
src/extract.rs   reading documents: PDF, Word (all eras), RTF, ODT, HTML, images
src/web.rs       fetching web pages and their schema.org recipe data
src/ai.rs        Ollama, the shared prompt and recipe format, and the no-AI parser
src/cloud.rs     Google Gemini, Anthropic Claude, OpenAI ChatGPT and local OpenAI-style servers
src/scanner.rs   scanning over eSCL (AirScan); scan_window.rs is its window
src/wia.rs       scanning through a Windows driver (WIA)
src/spreads.rs   pairing and flattening scans of an open book (uses FlatterScan)
src/photos.rs    finding and cutting out the photos on a scanned page
src/units.rs     ingredient parsing, unit conversion, shopping-list totals
src/pdf.rs       PDF export
src/transfer.rs  recipe files (export, import, processing for someone else)
src/secrets.rs   API keys and passwords in the system password store
src/config.rs    settings file
docs/            the user guide
web/recipes/     the optional web viewer (PHP): pages, assets/, lib/ (database, page layout, units.php: a port of units.rs)
web/setup-debian.sh  database setup for the viewer on Debian, Ubuntu or Raspberry Pi OS
packaging/       app icons, macOS Info.plist, Windows manifest and installer script
make-app.sh      builds and installs the macOS app
make-windows.sh  builds the Windows program and installer on a Mac
assets/fonts/    Liberation fonts embedded in exported PDFs (SIL Open Font License)
```

## Status

A personal project, working well for its author, along with its optional web viewer.

## License

MIT. See [LICENSE](LICENSE).
