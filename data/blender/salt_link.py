# Salt Link: sends Blender meshes to Roblox Studio through Salt.
#
# Install: Blender > Edit > Preferences > Add-ons > Install from Disk, pick
# this file (Salt saves it from Settings > Studio Link > Save Blender
# Add-on, or `salt studio blender-addon`). The panel is in the 3D view's
# sidebar (N), "Salt" tab.
#
# When updates go out (live, on save, only when asked, never) and what a
# mesh becomes in Studio are set in Salt's settings, not here: the add-on
# asks Salt, so both sides always agree.

bl_info = {
    "name": "Salt Link",
    "author": "Salt",
    "version": (0, 0, 0),  # __SALT_VERSION__
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > Salt",
    "description": "Send meshes to Roblox Studio through Salt, live or on demand",
    "category": "Import-Export",
}

import base64
import hashlib
import json
import os
import queue
import threading
import time
import urllib.error
import urllib.request
import uuid

import bpy
from bpy.app.handlers import persistent

try:
    import numpy as np
except ImportError:  # Blender ships numpy; this is only for linters.
    np = None

APP_ID = "io.github.glockerz.Salt"
DEFAULT_PORT = 13470
LIVE_INTERVAL = 0.1  # seconds between live sends
CONFIG_INTERVAL = 1.0  # seconds between asking Salt for its settings
LIVE_TEXTURE = 512
COMMIT_TEXTURE = 1024
ID_PROP = "salt_id"


def _salt_dirs():
    home = os.path.expanduser("~")
    xdg = os.environ.get("XDG_CONFIG_HOME") or os.path.join(home, ".config")
    # Salt from Flathub/its own flatpak first, then a native install.
    return [
        os.path.join(home, ".var", "app", APP_ID, "config", "salt"),
        os.path.join(xdg, "salt"),
    ]


def discover():
    """The port and pairing key of the Salt on this computer, if found."""
    token = os.environ.get("SALT_LINK_TOKEN", "")
    port = int(os.environ["SALT_LINK_PORT"]) if os.environ.get("SALT_LINK_PORT", "").isdigit() else None
    for d in _salt_dirs():
        if not token:
            try:
                with open(os.path.join(d, "link-token")) as f:
                    token = f.read().strip()
            except OSError:
                pass
        if port is None:
            try:
                import tomllib

                with open(os.path.join(d, "config.toml"), "rb") as f:
                    port = tomllib.load(f).get("link", {}).get("port")
            except (OSError, ValueError, ImportError):
                pass
    return port, token


def prefs():
    addon = bpy.context.preferences.addons.get(__name__)
    return addon.preferences if addon else None


def endpoint():
    p = prefs()
    port, token = discover()
    if p is not None:
        if p.port:
            port = p.port
        if p.token.strip():
            token = p.token.strip()
    return port or DEFAULT_PORT, token


# ---------------------------------------------------------------------------
# Talking to Salt, on a thread so Blender never waits for the network.


class Link:
    def __init__(self):
        self.lock = threading.Lock()
        self.wake = threading.Event()
        self.pending = {}  # object key -> object payload (newest wins)
        self.removed = set()
        self.batches = queue.Queue()  # save/manual/request batches, in order
        self.config = {}
        self.connected = False
        self.error = ""
        self.last_errors = []
        self.requests = queue.Queue()
        self.thread = None
        self.running = False
        self.sent = 0
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def start(self):
        if self.running:
            return
        self.running = True
        self.thread = threading.Thread(target=self.run, name="salt-link", daemon=True)
        self.thread.start()

    def stop(self):
        self.running = False
        self.wake.set()
        self.connected = False

    def http(self, method, path, body=None, timeout=10):
        port, token = endpoint()
        data = None if body is None else json.dumps(body, separators=(",", ":")).encode()
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}{path}",
            data=data,
            method=method,
            headers={"X-Salt-Token": token, "Content-Type": "application/json"},
        )
        try:
            with self.opener.open(req, timeout=timeout) as r:
                return r.status, json.loads(r.read() or b"{}")
        except urllib.error.HTTPError as e:
            try:
                return e.code, json.loads(e.read() or b"{}")
            except ValueError:
                return e.code, {"error": str(e)}

    def queue_live(self, objects, removed=()):
        with self.lock:
            for o in objects:
                self.pending[o["id"]] = o
            self.removed.update(removed)
        self.wake.set()

    def queue_batch(self, body):
        self.batches.put(body)
        self.wake.set()

    def post_mesh(self, body):
        try:
            status, reply = self.http("POST", "/blender/mesh", body, timeout=30)
        except OSError as e:
            self.error = f"can't reach Salt: {e}"
            self.connected = False
            return False
        if status == 202:
            self.sent += len(body.get("objects", []))
            self.last_errors = reply.get("errors", [])
            if self.last_errors:
                self.error = "; ".join(self.last_errors)
            return True
        self.error = reply.get("error", f"Salt answered {status}")
        return False

    def run(self):
        next_config = 0.0
        while self.running:
            self.wake.wait(timeout=0.25)
            self.wake.clear()
            now = time.monotonic()
            if now >= next_config:
                next_config = now + CONFIG_INTERVAL
                try:
                    status, cfg = self.http("GET", "/blender/config", timeout=3)
                    if status == 200:
                        self.config = cfg
                        self.connected = True
                        self.error = ""
                        for r in cfg.get("requests", []):
                            self.requests.put(r)
                    else:
                        self.connected = False
                        self.error = cfg.get("error", f"Salt answered {status}")
                except OSError as e:
                    self.connected = False
                    self.error = "Salt isn't running (open Studio through Salt)" if "refused" in str(e) else str(e)
            if not self.connected:
                continue
            while not self.batches.empty():
                self.post_mesh(self.batches.get())
            with self.lock:
                objects = list(self.pending.values())
                removed = list(self.removed)
                self.pending.clear()
                self.removed.clear()
            if objects or removed:
                self.post_mesh({"reason": "live", "objects": objects, "removed": removed})


LINK = Link()


# ---------------------------------------------------------------------------
# Reading meshes


def object_key(obj, assign=True):
    """A stable id for the object, kept in the .blend file. Duplicated
    objects copy custom properties, so a copy gets a new id."""
    key = obj.get(ID_PROP)
    owner = STATE.owners.get(key) if key else None
    if key and owner is not None and owner != obj.name_full and owner in bpy.data.objects:
        other = bpy.data.objects[owner]
        if other.get(ID_PROP) == key:
            key = None  # this one is the copy
    if not key and assign:
        key = uuid.uuid4().hex
        obj[ID_PROP] = key
    if key:
        STATE.owners[key] = obj.name_full
    return key


def base_color_and_image(obj):
    """(linear RGBA, image or None) from the first material."""
    mat = obj.active_material
    if mat is None:
        return None, None
    color = list(mat.diffuse_color)
    image = None
    if mat.use_nodes and mat.node_tree:
        for node in mat.node_tree.nodes:
            if node.type == "BSDF_PRINCIPLED":
                inp = node.inputs.get("Base Color")
                if inp is None:
                    break
                if inp.is_linked:
                    src = inp.links[0].from_node
                    if src.type == "TEX_IMAGE" and src.image is not None:
                        image = src.image
                else:
                    color = list(inp.default_value)
                break
    return color, image


def texture_payload(image, max_side):
    w, h = image.size
    if w == 0 or h == 0:
        return None
    px = np.empty(w * h * 4, dtype=np.float32)
    image.pixels.foreach_get(px)
    px = px.reshape(h, w, 4)
    scale = max(w, h) / max_side
    if scale > 1:
        ys = (np.arange(int(h / scale)) * scale).astype(int)
        xs = (np.arange(int(w / scale)) * scale).astype(int)
        px = px[ys][:, xs]
    # Blender's rows go bottom-up; Roblox's top-down.
    px = np.ascontiguousarray(px[::-1])
    data = (np.clip(px, 0.0, 1.0) * 255 + 0.5).astype(np.uint8).tobytes()
    th, tw = px.shape[0], px.shape[1]
    return {"w": tw, "h": th, "data": base64.b64encode(data).decode(), "hash": hashlib.sha1(data).hexdigest()}


def extract(obj, depsgraph, with_texture, max_side=LIVE_TEXTURE):
    """The add-on's payload for one mesh object, or (None, error)."""
    ev = obj.evaluated_get(depsgraph)
    try:
        mesh = ev.to_mesh()
    except RuntimeError as e:
        return None, f"{obj.name}: {e}"
    try:
        mesh.calc_loop_triangles()
        nv, nt = len(mesh.vertices), len(mesh.loop_triangles)
        if nt == 0:
            return None, f"{obj.name} has no faces"
        co = np.empty(nv * 3, dtype=np.float32)
        mesh.vertices.foreach_get("co", co)
        tri_v = np.empty(nt * 3, dtype=np.int32)
        mesh.loop_triangles.foreach_get("vertices", tri_v)
        tri_l = np.empty(nt * 3, dtype=np.int32)
        mesh.loop_triangles.foreach_get("loops", tri_l)
        smooth = np.empty(nt, dtype=bool)
        mesh.loop_triangles.foreach_get("use_smooth", smooth)
        out = {
            "id": object_key(obj),
            "name": obj.name,
            "positions": np.round(co, 5).tolist(),
            "triangles": tri_v.tolist(),
            "smooth": smooth.astype(np.int8).tolist(),
            "matrix": [v for row in ev.matrix_world for v in row],
        }
        if mesh.uv_layers.active is not None:
            uv = np.empty(len(mesh.loops) * 2, dtype=np.float32)
            mesh.uv_layers.active.data.foreach_get("uv", uv)
            uv = uv.reshape(-1, 2)[tri_l]
            out["uvs"] = np.round(uv, 5).ravel().tolist()
        attr = mesh.color_attributes.active_color
        if attr is not None and attr.domain in ("CORNER", "POINT"):
            n = len(attr.data)
            col = np.empty(n * 4, dtype=np.float32)
            attr.data.foreach_get("color", col)
            col = col.reshape(-1, 4)
            col = col[tri_l] if attr.domain == "CORNER" else col[tri_v]
            out["colors"] = np.round(col, 4).ravel().tolist()
        color, image = base_color_and_image(obj)
        if color is not None:
            out["color"] = [round(c, 4) for c in color]
        if with_texture:
            tex = texture_payload(image, max_side) if image is not None else None
            key = out["id"]
            if tex is None:
                if STATE.textures.get(key) is not None:
                    out["texture"] = None  # removed
                STATE.textures[key] = None
            elif STATE.textures.get(key) != tex["hash"] or max_side != LIVE_TEXTURE:
                out["texture"] = tex
                STATE.textures[key] = tex["hash"]
        return out, None
    finally:
        ev.to_mesh_clear()


# ---------------------------------------------------------------------------
# What to send, and when


class State:
    def __init__(self):
        self.dirty = set()  # object names changed since the last live send
        self.tex_dirty = set()
        self.synced = {}  # key -> object name, for noticing deletions
        self.owners = {}  # key -> object name
        self.textures = {}  # key -> last texture hash sent
        self.last_live = 0.0
        self.errors = []


STATE = State()


def selected():
    # Right after an object is deleted the list can hold None.
    return [o for o in bpy.context.view_layer.objects if o is not None and o.select_get()]


def scope_objects(scene, only=None):
    if only is not None:
        objs = [bpy.data.objects.get(n) for n in only]
        return [o for o in objs if o is not None and o.type == "MESH"]
    s = scene.salt_link
    if s.scope == "SELECTED":
        objs = selected()
    elif s.scope == "COLLECTION" and s.collection is not None:
        objs = s.collection.all_objects
    else:
        objs = scene.objects
    return [o for o in objs if o is not None and o.type == "MESH" and o.visible_get()]


def textures_on():
    return bool(LINK.config.get("textures", True))


def build(objs, max_side=LIVE_TEXTURE, force_texture=False):
    deps = bpy.context.evaluated_depsgraph_get()
    payload, errors = [], []
    for o in objs:
        tex = textures_on() and (force_texture or o.name in STATE.tex_dirty or object_key(o, False) not in STATE.textures)
        p, err = extract(o, deps, tex, max_side)
        if err:
            errors.append(err)
        else:
            payload.append(p)
            STATE.synced[p["id"]] = o.name_full
        STATE.tex_dirty.discard(o.name)
    STATE.errors = errors
    return payload


def removed_keys():
    gone = []
    for key, name in list(STATE.synced.items()):
        obj = bpy.data.objects.get(name)
        if obj is None or obj.get(ID_PROP) != key:
            # Renamed objects keep their key; look for it.
            found = next((o for o in bpy.data.objects if o.get(ID_PROP) == key), None)
            if found is None:
                gone.append(key)
                del STATE.synced[key]
                STATE.textures.pop(key, None)
            else:
                STATE.synced[key] = found.name_full
    return gone


def send(reason, objs=None, commit=False, request=None):
    """Sends a batch now (save, manual or an AI tool's request)."""
    scene = bpy.context.scene
    objs = scope_objects(scene) if objs is None else objs
    max_side = COMMIT_TEXTURE if commit else LIVE_TEXTURE
    body = {"reason": reason, "commit": commit, "objects": build(objs, max_side, force_texture=commit)}
    if request is not None:
        body["request"] = request
    LINK.queue_batch(body)
    return len(body["objects"])


def live_enabled():
    return LINK.connected and LINK.config.get("sync") == "live" and LINK.config.get("enabled", True)


def flush_live():
    """Sends objects that changed, at most every LIVE_INTERVAL."""
    if not live_enabled():
        STATE.dirty.clear()
        return
    now = time.monotonic()
    if now - STATE.last_live < LIVE_INTERVAL:
        return
    scene = bpy.context.scene
    in_scope = {o.name for o in scope_objects(scene)}
    names = [n for n in STATE.dirty if n in in_scope]
    STATE.dirty.clear()
    removed = removed_keys()
    if not names and not removed:
        return
    STATE.last_live = now
    objs = [bpy.data.objects[n] for n in names if n in bpy.data.objects]
    LINK.queue_live(build(objs), removed)


def handle_requests():
    while not LINK.requests.empty():
        r = LINK.requests.get()
        names = r.get("objects")
        objs = scope_objects(bpy.context.scene, only=names) if names else [o for o in selected() if o.type == "MESH"]
        send("manual", objs, commit=bool(r.get("commit")), request=r.get("id"))


def tick():
    """Main-thread timer: live sends and AI-tool requests."""
    if not LINK.running:
        return None
    try:
        handle_requests()
        flush_live()
    except Exception as e:  # keep the timer alive
        STATE.errors = [str(e)]
    return 0.05


@persistent
def on_depsgraph(scene, depsgraph):
    if not LINK.running or not live_enabled():
        return
    for u in depsgraph.updates:
        idb = u.id
        if isinstance(idb, bpy.types.Object):
            if idb.type == "MESH" and (u.is_updated_geometry or u.is_updated_transform):
                STATE.dirty.add(idb.original.name)
        elif isinstance(idb, (bpy.types.Material, bpy.types.Image, bpy.types.ShaderNodeTree)):
            # Material or texture edits: resend objects using it, with texture.
            for o in scene.objects:
                if o is not None and o.type == "MESH" and o.active_material is not None:
                    STATE.dirty.add(o.name)
                    STATE.tex_dirty.add(o.name)
        elif isinstance(idb, bpy.types.Mesh):
            for o in scene.objects:
                if o is not None and o.type == "MESH" and o.data is not None and o.data.name == idb.original.name:
                    STATE.dirty.add(o.name)


@persistent
def on_save(*_args):
    if LINK.running and LINK.connected and LINK.config.get("sync") in ("live", "save"):
        send("save")


@persistent
def on_load(*_args):
    STATE.__init__()


# ---------------------------------------------------------------------------
# UI


class SaltLinkPreferences(bpy.types.AddonPreferences):
    bl_idname = __name__

    port: bpy.props.IntProperty(name="Port", description="0 finds Salt's port on its own", default=0, min=0, max=65535)
    token: bpy.props.StringProperty(
        name="Pairing Key",
        description="Leave empty to read it from Salt's files; otherwise copy it from Salt's settings",
        subtype="PASSWORD",
    )
    auto_connect: bpy.props.BoolProperty(name="Connect when Blender starts", default=True)

    def draw(self, context):
        col = self.layout.column()
        port, token = discover()
        col.label(text=f"Found Salt: port {port or DEFAULT_PORT}, key {'yes' if token else 'not found'}")
        col.prop(self, "token")
        col.prop(self, "port")
        col.prop(self, "auto_connect")


class SaltLinkSceneSettings(bpy.types.PropertyGroup):
    scope: bpy.props.EnumProperty(
        name="Send",
        items=[
            ("SELECTED", "Selected", "Selected mesh objects"),
            ("COLLECTION", "Collection", "Mesh objects in one collection"),
            ("VISIBLE", "Visible", "All visible mesh objects"),
        ],
        default="SELECTED",
    )
    collection: bpy.props.PointerProperty(name="Collection", type=bpy.types.Collection)


class SALT_OT_connect(bpy.types.Operator):
    bl_idname = "salt.connect"
    bl_label = "Connect to Salt"
    bl_description = "Start talking to Salt (and Studio through it)"

    def execute(self, context):
        start()
        return {"FINISHED"}


class SALT_OT_disconnect(bpy.types.Operator):
    bl_idname = "salt.disconnect"
    bl_label = "Disconnect"

    def execute(self, context):
        LINK.stop()
        return {"FINISHED"}


class SALT_OT_send(bpy.types.Operator):
    bl_idname = "salt.send"
    bl_label = "Send to Studio"
    bl_description = "Send the meshes now, whatever the update setting (except Off)"

    commit: bpy.props.BoolProperty(name="Upload", default=False)

    def execute(self, context):
        if not LINK.connected:
            self.report({"ERROR"}, LINK.error or "Not connected to Salt")
            return {"CANCELLED"}
        if LINK.config.get("sync") == "off":
            self.report({"ERROR"}, "Blender updates are off in Salt's settings")
            return {"CANCELLED"}
        n = send("manual", commit=self.commit)
        if STATE.errors:
            self.report({"WARNING"}, "; ".join(STATE.errors))
        self.report({"INFO"}, f"Sent {n} mesh{'es' if n != 1 else ''} to Studio")
        return {"FINISHED"}


SYNC_WORDS = {
    "live": "Live, while you edit",
    "save": "When you save the .blend",
    "manual": "Only with Send (or an AI tool)",
    "off": "Off",
}


class SALT_PT_panel(bpy.types.Panel):
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "Salt"
    bl_label = "Roblox Studio"

    def draw(self, context):
        layout = self.layout
        s = context.scene.salt_link
        if not LINK.running:
            layout.operator("salt.connect", icon="LINKED")
            return
        box = layout.box()
        if LINK.connected:
            cfg = LINK.config
            box.label(text="Salt connected", icon="CHECKMARK")
            box.label(text="Studio: " + ("place open" if cfg.get("studio") else "no place open"),
                      icon="CHECKMARK" if cfg.get("studio") else "ERROR")
            box.label(text="Updates: " + SYNC_WORDS.get(cfg.get("sync", ""), "?"))
            box.label(text="Meshes: " + ("uploaded assets" if cfg.get("mesh") == "asset" else "previews (EditableMesh)"))
            box.label(text=f"Scale: {cfg.get('scale', 1)} studs per unit")
        else:
            box.label(text=LINK.error or "Connecting…", icon="ERROR")
        layout.prop(s, "scope")
        if s.scope == "COLLECTION":
            layout.prop(s, "collection")
        row = layout.row(align=True)
        row.enabled = LINK.connected and LINK.config.get("sync") != "off"
        row.operator("salt.send", icon="EXPORT").commit = False
        op = row.operator("salt.send", text="Upload", icon="WORLD")
        op.commit = True
        for e in (STATE.errors or LINK.last_errors)[:4]:
            layout.label(text=e, icon="ERROR")
        layout.operator("salt.disconnect", icon="UNLINKED")


CLASSES = (
    SaltLinkPreferences,
    SaltLinkSceneSettings,
    SALT_OT_connect,
    SALT_OT_disconnect,
    SALT_OT_send,
    SALT_PT_panel,
)


def start():
    LINK.start()
    if not bpy.app.timers.is_registered(tick):
        bpy.app.timers.register(tick, first_interval=0.1, persistent=True)
    if not bpy.app.timers.is_registered(redraw):
        bpy.app.timers.register(redraw, first_interval=1.0, persistent=True)


def redraw():
    if not LINK.running:
        return None
    for window in getattr(bpy.context.window_manager, "windows", []):
        for area in window.screen.areas:
            if area.type == "VIEW_3D":
                area.tag_redraw()
    return 1.0


def register():
    for c in CLASSES:
        bpy.utils.register_class(c)
    bpy.types.Scene.salt_link = bpy.props.PointerProperty(type=SaltLinkSceneSettings)
    bpy.app.handlers.depsgraph_update_post.append(on_depsgraph)
    bpy.app.handlers.save_post.append(on_save)
    bpy.app.handlers.load_post.append(on_load)
    p = prefs()
    if p is None or p.auto_connect:
        start()


def unregister():
    LINK.stop()
    for t in (tick, redraw):
        if bpy.app.timers.is_registered(t):
            bpy.app.timers.unregister(t)
    for lst, fn in (
        (bpy.app.handlers.depsgraph_update_post, on_depsgraph),
        (bpy.app.handlers.save_post, on_save),
        (bpy.app.handlers.load_post, on_load),
    ):
        if fn in lst:
            lst.remove(fn)
    del bpy.types.Scene.salt_link
    for c in reversed(CLASSES):
        bpy.utils.unregister_class(c)
