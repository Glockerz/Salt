# Salt

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="data/icons/white/256x256/salt.png">
  <img src="data/icons/black/256x256/salt.png" width="96" align="right" alt="Salt logo">
</picture>

Salt runs **Roblox Studio on Linux**. It is a Rust rewrite of
[Vinegar](https://github.com/vinegarhq/vinegar) by VinegarHQ, focused on speed
and stability, with a built-in bridge for Roblox Studio's MCP server (for AI
assistants such as Claude Code), its own Studio tools, and live mesh import
from Blender. Salt is not affiliated with or endorsed by VinegarHQ or Roblox.

## Install

You need a 64-bit Linux system with [Flatpak](https://flatpak.org/setup/) and
the Flathub repository set up, and up-to-date graphics drivers.

**1. Download Salt**

```sh
curl -LO https://github.com/Glockerz/Salt/releases/latest/download/salt.flatpak
```

(Without `curl`: `wget https://github.com/Glockerz/Salt/releases/latest/download/salt.flatpak`,
or on Void Linux, which has neither: `xbps-fetch https://github.com/Glockerz/Salt/releases/latest/download/salt.flatpak`.)

(Or download `salt.flatpak` from the
[latest release](https://github.com/Glockerz/Salt/releases/latest) in your
browser.)

**2. Install it**

```sh
flatpak install --user --reinstall ./salt.flatpak
```

Answer `y` if Flatpak asks to install the GNOME runtime from Flathub.
(`--reinstall` lets the same command replace an older Salt; your settings and
Studio data are kept.)

**3. Start Salt**

Open **Salt** from your application menu, or run:

```sh
flatpak run io.github.glockerz.Salt
```

The first time, Salt shows a welcome page. Close it and open Salt again: it
downloads Wine and Roblox Studio (about 1 GB, a few minutes), then starts
Studio. Later launches take a second or two.

To change settings, search your launcher for **Salt Settings**, or run
`flatpak run io.github.glockerz.Salt manage`.

Salt follows your system's light or dark preference; choose **Light** or
**Dark** under **Settings → Appearance** to override it (or set
`theme = "dark"` in the config file). Dark mode also darkens Studio's
Windows-style dialogs and menus.

Salt's windows follow your desktop's light/dark preference and its GTK 4 theme
colors (`~/.config/gtk-4.0/gtk.css`, which KDE and theming tools such as
Gradience write).

Salt's icon is black on light themes and white on dark ones. If your desktop
doesn't report dark mode (common with custom themes), pick the icon in
**Settings → App Icon**, or set `icon = "white"` (or `"black"`) in
`~/.var/app/io.github.glockerz.Salt/config/salt/config.toml`.

### Install without GitHub (mirror)

If you can't reach GitHub's releases, the same `salt.flatpak` is mirrored on a
public paste host as a self-verifying payload. Each payload is a plain file
whose download URL **rotates on every update**. This one command looks up the
current URL, downloads the payload, checks its SHA-256, extracts it and installs
`salt.flatpak` (adding Flathub if needed). It works the same in bash, zsh and
fish:

```sh
curl -fsSL https://raw.githubusercontent.com/Glockerz/Salt/main/mirror/get-salt.sh | sh
```

No `curl`? Use `wget` instead:

```sh
wget -qO- https://raw.githubusercontent.com/Glockerz/Salt/main/mirror/get-salt.sh | sh
```

A fresh Void Linux install has neither; use its own `xbps-fetch`:

```sh
xbps-fetch -o get-salt.sh https://raw.githubusercontent.com/Glockerz/Salt/main/mirror/get-salt.sh
sh get-salt.sh
```

If `raw.githubusercontent.com` is blocked too, find the payload URL by hand,
either from the ✓ status named **`mirror/salt-001.txt`** on the latest `main`
commit or from the `url=` on the `RESULT` line of `mirror/state.json` on the
[`mirror-state`](https://github.com/Glockerz/Salt/tree/mirror-state) branch.
Run these three commands, replacing `PAYLOAD_URL` in the first one with that address:

```sh
curl -fsSL PAYLOAD_URL -o salt.txt    # or: wget -qO salt.txt PAYLOAD_URL
                                      # or: xbps-fetch -o salt.txt PAYLOAD_URL
sh salt.txt ./salt
sh salt/install.sh
```

Start Salt as in step 3 above. The payload carries the same build as the
matching GitHub release.

### Commands

| What | Command |
|---|---|
| Start Roblox Studio | `flatpak run io.github.glockerz.Salt` |
| Open settings | `flatpak run io.github.glockerz.Salt manage` |
| Edit the config file | `xdg-open ~/.var/app/io.github.glockerz.Salt/config/salt/config.toml` |
| Open the logs folder | `xdg-open ~/.var/app/io.github.glockerz.Salt/cache/salt/logs` |
| Stop Studio and Wine | `flatpak kill io.github.glockerz.Salt` |
| Show the version | `flatpak run io.github.glockerz.Salt --version` |
| Studio tools from the shell | `flatpak run io.github.glockerz.Salt studio help` |

### Coming from Vinegar

Your Studio login, settings and installation can be moved over, so nothing
is downloaded again. Close Roblox Studio and Vinegar, install Salt (steps 1
and 2), then run:

```sh
curl -fsSL https://raw.githubusercontent.com/Glockerz/Salt/main/scripts/migrate-from-vinegar.sh | sh
```

Without `curl`:

```sh
wget -qO- https://raw.githubusercontent.com/Glockerz/Salt/main/scripts/migrate-from-vinegar.sh | sh
```

On a fresh Void Linux install, which has neither:

```sh
xbps-fetch -o migrate-from-vinegar.sh https://raw.githubusercontent.com/Glockerz/Salt/main/scripts/migrate-from-vinegar.sh
sh migrate-from-vinegar.sh
```

After that you can remove Vinegar:

```sh
flatpak uninstall --delete-data org.vinegarhq.Vinegar
```

### Updating

Salt updates itself: when you open Studio, it checks GitHub for a newer
release in the background and installs it, and the next launch uses it. A
notification tells you when that happens. Turn it off in **Settings → Behavior →
Automatic Updates**, or with `auto_update = false` in `config.toml`.

Salt 2.0.6 and older can't do this yet, so install 2.0.7 by hand once, the same
way as above (steps 1 and 2), or with the mirror command. Roblox Studio itself
updates automatically when Salt starts.

### Uninstalling

```sh
flatpak uninstall --delete-data io.github.glockerz.Salt
rm -f ~/.local/share/icons/hicolor/*/apps/io.github.glockerz.Salt.png
```

(The second line removes the white icon Salt adds on dark desktops, if any.)

## Roblox Studio MCP (Claude Code and other AI tools)

Salt includes an MCP server that connects AI tools to Roblox Studio's built-in
MCP server. To add it to Claude Code:

```sh
claude mcp add --scope user Roblox_Studio -- flatpak run io.github.glockerz.Salt mcp
```

For other MCP clients, use the command `flatpak run io.github.glockerz.Salt mcp`
(stdio transport).

It can be started before Studio: until Studio is running it offers no tools,
then the Studio tools appear on their own, and they come back after Studio
restarts. Reconnecting the MCP server while Studio is open is safe.

## Studio Link: Salt's own Studio tools and Blender

With **Settings → Studio Link** on (the default), Salt adds a small plugin
(`SaltLink`) to Studio when Studio starts; it is listed under **Plugins →
Manage Plugins**. AI tools and Blender then work in Studio through Salt, on
top of what Studio's own MCP server offers. If Studio asks whether SaltLink
may connect to `127.0.0.1`, allow it.

The same `Roblox_Studio` MCP server from above lists these tools next to
Studio's while Salt runs:

| Tool | What it does |
|---|---|
| `salt_run` | Runs Luau and returns its result, prints and errors (with line numbers); one undo step |
| `salt_query` | Finds instances by class, name, tag; reads chosen properties |
| `salt_apply` | A batch of edits (set, create, delete, move, tag, attribute) as one undo step, all or nothing |
| `salt_output` | Studio's Output, read from its log files, so it works while Studio is busy or playtesting |
| `salt_screenshot` | Captures Studio's window, so the AI can see what changed |
| `salt_playtest` | Starts (Play or Run) and stops playtests |
| `salt_import_file` | Imports a Wavefront `.obj` file as a MeshPart |
| `salt_import_from_blender` | Sends the Blender selection (or named objects) to Studio |
| `salt_status` | Shows what is connected |

They are also on the command line, e.g. `salt studio run -e 'return #workspace:GetChildren()'`,
`salt studio output --follow --level errors`, `salt studio screenshot shot.png`
(prefix with `flatpak run io.github.glockerz.Salt`).

AI tools learn how to use them from the MCP server's instructions and the
tool descriptions. The full guide, with paths, edit ops, value formats,
playtests and meshes, is [docs/studio-link.md](docs/studio-link.md); `salt
studio guide` prints it, so an agent using only the command line can read it
too.

### Blender

1. In Salt's settings, **Studio Link → Save Blender Add-on…** (or
   `salt studio blender-addon`), then in Blender: **Edit → Preferences →
   Add-ons → Install from Disk**. The add-on finds Salt on its own; if your
   Blender can't read Salt's files, paste the **Pairing Key** from Salt's
   settings into the add-on's preferences.
2. Open Studio through Salt, with a place open. In Blender's 3D view press
   **N** and open the **Salt** tab.

How it behaves is set in Salt's settings, so Blender and Studio always agree:

| Setting | Choices |
|---|---|
| Blender Updates | **Live** (changes appear in Studio while you edit), **When Blender saves**, **Only when asked** (the add-on's Send button or an AI tool), **Off** |
| Blender Meshes | **Preview**: an EditableMesh, instant, but not saved with the place until you press **Upload**. **Uploaded Asset**: uploaded with your Roblox account (no API key) every time, so it is saved, but never live. Uploading needs Studio's CreateAssetAsync beta: **File → Beta Features** in Studio |
| Studs per Blender Unit | Scale (default 1) |
| Blender Textures | Send image textures (the Base Color image) as well as shapes and colors |
| Keep Studio Position | When a mesh is sent again (a re-imported file, or Blender), leave the part where you moved or rotated it in Studio instead of placing it as in the file or Blender |

Salt converts Blender's Z-up to Roblox's Y-up, applies object scale and
mirroring, keeps the object's origin as the part's pivot, and refuses meshes
over Roblox's limits (60,000 vertices, 20,000 triangles) with the reason.
While you drag vertices only their positions are sent, and updates are
coalesced, so Studio always shows the newest state rather than a backlog.
Uploads of a mesh that hasn't changed are reused rather than repeated.

The link listens on `127.0.0.1` only and needs the pairing key; the key and
port are in `~/.var/app/io.github.glockerz.Salt/config/salt/` (`link-token`,
and `[link]` in `config.toml`).

## What's different from Vinegar

**Stability**

- Studio's log is read from the files Studio writes, instead of through
  Wine's debug channel, which made every Studio thread that logged write
  through a pipe synchronously. Discord Rich Presence no longer makes network
  requests while holding up that pipe.
- Fixes intermittent 5-second stalls on network lookups (glibc's parallel
  IPv4/IPv6 queries, which some routers drop) for Salt and for Studio.
- Fixes Wine's `fixme:seh` log flood (a `WINEDEBUG` ordering bug).
- The MCP bridge runs Studio's MCP server inside Salt's sandbox. Running it
  from a separate Flatpak sandbox, as a plain wrapper does, makes wineserver
  signal processes by IDs that mean something else in its sandbox (in testing
  this killed the launcher), and could leave Studio depending on a sandbox
  that disappears on reconnect.
- Interrupted downloads can no longer leave a broken Wine build behind;
  settings files are written atomically; no line-length limit when reading
  large Studio settings from the registry.

**Speed**

- Wine setup runs at the same time as the downloads instead of after them.
- Studio packages download 8 at a time, largest first, and are checked while
  they download; mirrors are probed in parallel.
- Skips re-applying the Wine theme on every launch.
- On a test machine, launching an up-to-date Studio took about 1 s of setup
  (Vinegar: about 5 s), and installing Studio from scratch took 45 s for
  562 MiB.

## Building from source

Salt builds as a Flatpak with `flatpak-builder`:

```sh
flatpak install --user flathub org.flatpak.Builder org.gnome.Sdk//50 org.freedesktop.Sdk.Extension.rust-stable//25.08
git clone https://github.com/Glockerz/Salt && cd Salt
make flatpak     # builds and installs io.github.glockerz.Salt for your user
make bundle      # also writes salt.flatpak
```

For development, `./sdk.sh` runs commands inside the GNOME 50 SDK, e.g.
`./sdk.sh make test`. `tests/blender/run.sh` tests the Blender add-on end to
end against a real Studio Link (it needs Blender from Flathub). Native builds (`make native && sudo make install-native
PREFIX=/usr`) need a glibc system, as the default Wine build requires glibc.

| Crate | Ported from | |
|---|---|---|
| `crates/wine` | [sewnie/wine](https://github.com/sewnie/wine) | prefixes, registry parser/exporter, DXVK, WebView2 |
| `crates/rbxweb` | [sewnie/rbxweb](https://github.com/sewnie/rbxweb) | Roblox web API |
| `crates/rbxbin` | [sewnie/rbxbin](https://github.com/sewnie/rbxbin) | Studio deployments and installation |
| `crates/salt` | [vinegarhq/vinegar](https://github.com/vinegarhq/vinegar) | the app: GTK UI, bootstrapper, MCP bridge, Studio Link |
| `crates/layer` | Vinegar's Vulkan layer | fixes swapchain errors with the Vulkan renderer |

## License

GPL-3.0-only, like Vinegar and the libraries it is ported from. Salt's UI
definitions and translations come from Vinegar, and it uses Vinegar's
[Kombucha](https://github.com/vinegarhq/kombucha) Wine builds. The Vulkan layer
is based on Vinegar's layer (by tunis and V3L0C1T13S) and
baldurk/sample_layer (BSD-2-Clause). Discord Rich Presence uses Vinegar's
Discord application for its images.
