# Studio Link: a guide for AI agents and scripts

Salt's Studio Link lets a program work inside Roblox Studio: run Luau, find
and edit instances, read Output, take screenshots, run playtests and import
meshes. It is offered two ways, with the same tools behind both:

- **MCP**: the `salt_*` tools of the `Roblox_Studio` MCP server
  (`flatpak run io.github.glockerz.Salt mcp`), listed next to the tools of
  Studio's own MCP server.
- **Command line**: `salt studio <command>` (under Flatpak:
  `flatpak run io.github.glockerz.Salt studio <command>`). Results are JSON
  on stdout; errors go to stderr with a non-zero exit status.

Print this guide with `salt studio guide`.

## Before you start

1. Studio must be running through Salt with a place open (the start page has
   no place). Studio Link must be on in Salt's settings (the default).
2. Call `salt_status` (`salt studio status`). `studio_connected: true` and a
   plugin with `role: "edit"` mean you can go ahead. Each open place, and
   each playtest server, shows up as its own entry in `plugins`.
3. If a tool says the plugin isn't connected, ask the user to check
   **Plugins → Manage Plugins** in Studio for **SaltLink**, and to allow it to
   connect to `127.0.0.1` if Studio asks. Salt installs the plugin when Studio
   starts, so a restart of Studio fixes a missing plugin.

## Which tool for what

| Task | MCP tool | Command line |
|---|---|---|
| What is connected | `salt_status` | `salt studio status` |
| Find instances, read properties | `salt_query` | `salt studio query --class Part --props Size,Color` |
| Change, create, delete, tag | `salt_apply` | `salt studio apply ops.json` |
| Anything else in Luau | `salt_run` | `salt studio run -e 'return 1'` or `salt studio run file.luau` |
| Prints, warnings, errors | `salt_output` | `salt studio output --since N` / `--follow` |
| See the result | `salt_screenshot` | `salt studio screenshot shot.png` |
| Playtest | `salt_playtest` | `salt studio playtest start --mode play` / `playtest stop` |
| Import a .obj | `salt_import_file` | `salt studio import model.obj --scale 4` |
| Meshes from Blender | `salt_import_from_blender` | `salt studio blender [OBJECT ...]` |
| Any tool by name | (call it) | `salt studio call TOOL '{"json": "args"}'` |

Prefer `salt_query` and `salt_apply` to Luau for finding and editing: they
need no code, return paths you can reuse, and report exactly what changed.
Use `salt_run` for logic, services and anything they don't cover.

Everything a tool changes in the edited place is one undo step (Ctrl+Z in
Studio), named after the tool or the `name` you pass. Nothing is saved to
the place file or published until the user saves.

## Paths

Instances are named by dotted paths from `game`, starting with the service:
`Workspace.Map.Door`, `ReplicatedStorage.Modules.Util`. Service names are
their class names (`Workspace`, `Lighting`, `ServerScriptService`, ...).
`salt_query` and `salt_apply` return paths in this form. A name that
contains dots still works (`Workspace.v1.2.Model`): at each step the
shortest name that exists is taken, so `v1` wins over `v1.2` if both exist.
When two siblings share a name, the path finds the first; use `salt_run`
to tell them apart.

## salt_query

All filters are optional and combine:

- `root`: where to search (default: the whole game).
- `class`: matched with `IsA`, so `BasePart` finds Parts and MeshParts.
- `name`: a substring, or a Lua pattern when it starts with `^`
  (`^Door%d+$`).
- `tag`: a CollectionService tag.
- `depth`: how deep below `root` (1 = direct children).
- `properties`: property names to read for each match.
- `limit`: most matches (default 200); `truncated: true` says there were more.

Example: the anchored state of every part directly in Workspace:

```json
{"root": "Workspace", "class": "BasePart", "depth": 1, "properties": ["Anchored"]}
```

## salt_apply

`ops` is a list, applied in order, as one undo step. If an op fails, the
ones before it are undone and the error names the failing op.

| Op | Fields |
|---|---|
| `create` | `class`, `parent` (path), optional `name`, `props` |
| `set` | `path`, `props` |
| `delete` | `path` |
| `move` | `path`, `parent` |
| `tag` / `untag` | `path`, `tag` |
| `attr` | `path`, `name`, `value` (`null` removes it) |

A later op can use an instance an earlier op created, by its path.

Values in `props`:

| Type | Write it as |
|---|---|
| number, string, boolean | as is |
| Vector3 | `[x, y, z]` |
| CFrame | `[x, y, z]` (position only) or the 12 numbers of `CFrame.new` |
| Color3 | `[r, g, b]` with 0-1 components, `"#rrggbb"`, or a BrickColor name (`"Bright red"`) |
| UDim2 | `[xScale, xOffset, yScale, yOffset]` |
| Enum | the item name: `"Neon"`, `"Smooth"` |
| Instance reference | its path: `"Workspace.Target"` |

Example: a folder with an orange neon block in it, tagged:

```json
{"name": "Add block", "ops": [
  {"op": "create", "class": "Folder", "parent": "Workspace", "name": "Blocks"},
  {"op": "create", "class": "Part", "parent": "Workspace.Blocks", "name": "Block",
   "props": {"Size": [4, 2, 6], "Position": [0, 10, 0], "Color": "#ff8800",
             "Material": "Neon", "Anchored": true}},
  {"op": "tag", "path": "Workspace.Blocks.Block", "tag": "Pickup"}
]}
```

## salt_run

Runs Luau with plugin permissions and returns:

- `returned`: what the code returns, as JSON. Instances become their paths,
  Vector3/CFrame/Color3 become arrays, tables become objects or arrays.
- `printed`: what the code printed (with `print` and `warn`).
- Errors come back as the tool's error, with line numbers.

The code runs as a function body, so use `return` to send back a value.
It may yield (`task.wait`). `timeout` is in seconds (default 30, at most
300). Long loops should `task.wait()` now and then, or Studio freezes while
they run.

`target` chooses where it runs:

- `edit` (default): the place being edited.
- `server`: a running playtest's server.
- `client`: a running Play test's client (the player). Run mode has no
  client. Client code is passed on by the playtest server's plugin, because
  Studio lets only the server make HTTP requests.

## salt_playtest and testing

1. `salt_playtest` with `action: "start"` and `mode: "play"` (with a
   character, has a client) or `"run"` (no character, no client).
2. Inspect with `salt_run` and `target: "server"` or `"client"`, and read
   `salt_output`.
3. `action: "stop"` ends it. Changes made during a playtest are thrown away
   when it ends, as in Studio.

Only one playtest runs at a time. Start it from the edit place; stop goes to
the playtest's server.

## salt_output

Studio's Output (engine messages, prints and warnings from scripts and
plugins, errors), read from Studio's log files, so it works while Studio is
busy or playtesting. Every entry has a `seq`; pass the last call's
`next_since` as `since` to get only newer lines. Filter with `level`
(`all`, `warnings`, `errors`) and `contains`.

To see what your own code prints, `salt_run`'s `printed` is simpler.

## salt_screenshot

Returns a PNG of Studio's window (`max_width`, default 1280). Use it after a
visual change. To look at something, move the camera first with
`salt_run`, e.g.
`workspace.CurrentCamera.CFrame = CFrame.lookAt(target + Vector3.new(12, 8, 12), target)`.

## Meshes

`salt_import_file` imports a Wavefront `.obj` as a MeshPart under
`Workspace.Blender`; `salt_import_from_blender` sends objects from the open
Blender scene through the Salt Link add-on.

- By default the mesh is a **preview** (an EditableMesh): instant, but not
  saved with the place. `commit: true` uploads it with the Studio user's
  Roblox account so it is saved; that takes longer and creates an asset on
  their account, so ask before committing. Uploading needs Studio's
  CreateAssetAsync beta (**File → Beta Features**, then restart Studio); the
  error says so when it is off.
- Importing the same file or Blender object again updates the same MeshPart
  in place: its other properties (Color, Material, ...) are kept, and its
  size follows the mesh. Its position and rotation come from the file or
  Blender again, unless **Keep Studio Position** is on in Salt's settings:
  then the part stays where it was moved or rotated to in Studio (and moving
  the object in Blender no longer moves it). `salt_status` shows the setting
  as `keep_position`; the result says `kept_position: true` when it applied.
- `scale` is studs per file unit (default: the Blender scale setting, 1).
- Under Flatpak, Salt can read files only in the user's Documents and
  Pictures folders, so put `.obj` files there.
- Faces must wind counter-clockwise seen from outside, as Blender and most
  tools export; inside-out faces look dark or missing.
- Roblox's limits apply: 60,000 vertices and 20,000 triangles per mesh.
- `salt_import_from_blender` follows Salt's Blender settings and fails
  when Blender updates are off.

## Errors you may see

| Error | Meaning |
|---|---|
| "Salt's Studio plugin isn't connected" | No place open, the plugin isn't loaded, or Studio Link is off (see Before you start) |
| "No playtest server/client is running" | Start a playtest first; Run mode has no client |
| "a playtest is already running" | Stop it first |
| "Studio didn't answer within N s" | Studio is busy (a long script, a modal dialog) or closed |
| "Studio Link is off" | Turn on Settings → Studio Link in Salt |

## Security

The link listens on `127.0.0.1` only, requires the pairing key from Salt's
configuration (`link-token`), and refuses requests from web pages. Code sent
through it runs with plugin permissions in the user's Studio, on the user's
behalf: treat it like editing their game by hand.
