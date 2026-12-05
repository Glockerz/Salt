"""Blender side of tests/blender/run.sh: drives the Salt Link add-on and
plays Salt's Studio plugin, checking what reaches "Studio"."""

import json
import os
import sys
import threading
import time
import traceback
import urllib.request

import bpy

E2E = os.environ["SALT_E2E"]
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def token(name):
    with open(f"{E2E}/{name}/salt/link-token") as f:
        return f.read().strip()


def http(port, tok, method, path, body=None, timeout=30):
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=None if body is None else json.dumps(body).encode(),
        method=method,
        headers={"X-Salt-Token": tok, "Content-Type": "application/json"},
    )
    try:
        with OPENER.open(req, timeout=timeout) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read())


class FakeStudio(threading.Thread):
    """Polls like SaltLink.lua and answers every command."""

    def __init__(self, port, tok):
        super().__init__(daemon=True)
        self.port, self.tok = port, tok
        self.commands = []
        self.lock = threading.Lock()
        self.running = True

    def run(self):
        results = []
        while self.running:
            status, data = http(self.port, self.tok, "POST", "/plugin/poll",
                                {"instance": f"fake{self.port}", "role": "edit", "place": "E2E",
                                 "results": results, "wait": 1})
            results = []
            for c in data.get("commands", []):
                c["_at"] = time.monotonic()
                with self.lock:
                    self.commands.append(c)
                value = {"path": "Workspace.Blender." + c.get("name", "?"), "hash": c.get("hash")}
                if c.get("commit"):
                    value["asset_id"] = 1000 + len(self.commands)
                results.append({"id": c["id"], "ok": True, "value": value})

    def take(self):
        with self.lock:
            out, self.commands = self.commands, []
        return out

    def wait_for(self, pred, timeout=5.0, pump=None):
        deadline = time.monotonic() + timeout
        seen = []
        while time.monotonic() < deadline:
            if pump:
                pump()
            seen += self.take()
            hits = [c for c in seen if pred(c)]
            if hits:
                return hits, seen
            time.sleep(0.02)
        return [], seen


passed, failed = [], []


def check(name, cond, detail=""):
    (passed if cond else failed).append(name)
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f": {detail}"), flush=True)


def wait(pred, timeout=8.0, pump=None):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if pump:
            pump()
        if pred():
            return True
        time.sleep(0.05)
    return False


def touch(obj, dz=0.25, i=0):
    """A geometry edit, as a user would make one."""
    obj.data.vertices[i].co.z += dz
    obj.data.update()
    bpy.context.view_layer.update()


def main():
    bpy.ops.preferences.addon_install(filepath=f"{E2E}/salt_link.py", overwrite=True)
    bpy.ops.preferences.addon_enable(module="salt_link")
    import salt_link as sl

    studio = FakeStudio(13571, token("live"))
    studio.start()

    check("connects to Salt", wait(lambda: sl.LINK.connected and sl.LINK.config.get("studio")), sl.LINK.error)
    check("reads Salt's settings", sl.LINK.config.get("sync") == "live" and sl.LINK.config.get("mesh") == "editable",
          sl.LINK.config)

    # Start from an empty scene with one textured cube.
    for o in list(bpy.data.objects):
        bpy.data.objects.remove(o)
    bpy.ops.mesh.primitive_cube_add(size=2.0, location=(1.0, 2.0, 3.0))
    cube = bpy.context.active_object
    cube.name = "Crate"
    mat = bpy.data.materials.new("CrateMat")
    mat.use_nodes = True
    bsdf = mat.node_tree.nodes["Principled BSDF"]
    img = bpy.data.images.new("CrateTex", 600, 300)
    img.generated_color = (1.0, 0.0, 0.0, 1.0)
    tex = mat.node_tree.nodes.new("ShaderNodeTexImage")
    tex.image = img
    mat.node_tree.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
    cube.data.materials.append(mat)
    cube.select_set(True)
    sl.STATE.dirty.clear()

    # 1. A live edit reaches Studio, converted.
    touch(cube)
    check("depsgraph marks the edit", cube.name in sl.STATE.dirty, sl.STATE.dirty)
    hits, _ = studio.wait_for(lambda c: c["type"] == "mesh", pump=sl.flush_live)
    first = hits[0] if hits else {}
    check("live edit sent", bool(hits))
    check("8 vertices, 12 triangles", len(first.get("v", [])) == 24 and len(first.get("t", [])) == 36,
          (len(first.get("v", [])), len(first.get("t", []))))
    check("editable, not committed", first.get("mode") == "editable" and first.get("commit") is False)
    # Blender (1, 2, 3) is Roblox (1, 3, -2); the moved vertex shifts the center a little.
    cf = first.get("cf", [0, 0, 0])
    check("placed at the object (Z-up to Y-up)", abs(cf[0] - 1) < 0.2 and abs(cf[1] - 3) < 0.2 and abs(cf[2] + 2) < 0.2, cf)
    t = first.get("tex") or {}
    check("texture sent, scaled to 512", t.get("w") == 512 and t.get("h") == 256 and len(t.get("data", "")) > 0,
          {k: v for k, v in t.items() if k != "data"})
    check("UVs sent", len(first.get("ui", [])) == 36)
    check("stable id stored in the .blend", cube.get("salt_id") == first.get("key"))

    # 2. Moving vertices keeps the topology; the texture isn't resent.
    touch(cube, 0.5)
    hits, _ = studio.wait_for(lambda c: c["type"] == "mesh", pump=sl.flush_live)
    second = hits[0] if hits else {}
    check("same topology after moving a vertex", second.get("topo") == first.get("topo"))
    check("texture only by hash", second.get("tex") == {"hash": t.get("hash")}, second.get("tex"))
    check("positions changed", second.get("v") != first.get("v"))

    # 3. Changing the topology changes the hash.
    import bmesh

    bm = bmesh.new()
    bm.from_mesh(cube.data)
    bmesh.ops.subdivide_edges(bm, edges=bm.edges[:], cuts=1, use_grid_fill=True)
    bm.to_mesh(cube.data)
    bm.free()
    cube.data.update()
    bpy.context.view_layer.update()
    hits, _ = studio.wait_for(lambda c: c["type"] == "mesh", pump=sl.flush_live)
    check("subdivide sends new topology", bool(hits) and hits[0]["topo"] != first.get("topo"))

    # 4. Rapid edits are coalesced, and arrive quickly.
    studio.take()
    started = time.monotonic()
    for i in range(60):
        touch(cube, 0.01, i % 8)
        sl.flush_live()
        time.sleep(0.01)
    end_edit = time.monotonic()
    _, seen = studio.wait_for(lambda c: False, timeout=1.0, pump=sl.flush_live)
    meshes = [c for c in seen if c["type"] == "mesh"]
    check("60 edits coalesced", 2 <= len(meshes) <= 20, len(meshes))
    last = meshes[-1] if meshes else {}
    latency = last.get("_at", 99) - end_edit
    check("last edit arrives within 0.5 s", latency < 0.5, f"{latency:.3f}s over {end_edit - started:.2f}s of edits")
    print(f"INFO {len(meshes)} updates for 60 edits; last arrived {latency * 1000:.0f} ms after the last edit")

    # 5. A duplicate gets its own id.
    dup = cube.copy()
    dup.data = cube.data.copy()
    dup.name = "Crate.copy"
    bpy.context.collection.objects.link(dup)
    dup.location.x += 5
    bpy.context.view_layer.update()
    dup.select_set(True)
    n = sl.send("manual")
    hits, _ = studio.wait_for(lambda c: c.get("name") == "Crate.copy")
    check("manual send of the selection", n == 2, n)
    check("duplicate has its own id", bool(hits) and hits[0]["key"] != cube["salt_id"],
          (hits[0]["key"] if hits else None, cube.get("salt_id")))

    # 6. Deleting an object removes it in Studio.
    dup_key = dup["salt_id"]
    bpy.data.objects.remove(dup)
    sl.STATE.dirty.add(cube.name)
    hits, _ = studio.wait_for(lambda c: c["type"] == "mesh_remove", pump=sl.flush_live)
    check("delete removes it in Studio", bool(hits) and hits[0]["key"] == dup_key)

    # 7. An AI tool asks for meshes (salt_import_from_blender).
    result = {}

    def call(args):
        result["r"] = http(13571, token("live"), "POST", "/call",
                           {"tool": "salt_import_from_blender", "args": args}, timeout=60)

    th = threading.Thread(target=call, args=({"objects": ["Crate"]},))
    th.start()
    wait(lambda: not th.is_alive(), timeout=15, pump=sl.handle_requests)
    r = result.get("r", (0, {}))[1]
    check("AI tool import round trip", r.get("ok") and r["value"]["imported"][0]["path"] == "Workspace.Blender.Crate", r)

    # 8. Committing uploads, with the full-size texture.
    studio.take()
    th = threading.Thread(target=call, args=({"objects": ["Crate"], "commit": True},))
    th.start()
    wait(lambda: not th.is_alive(), timeout=15, pump=sl.handle_requests)
    cmds = [c for c in studio.take() if c["type"] == "mesh"]
    c = cmds[0] if cmds else {}
    check("commit flag reaches Studio", c.get("commit") is True)
    check("commit sends the larger texture", (c.get("tex") or {}).get("w") == 600, (c.get("tex") or {}).get("w"))
    r = result.get("r", (0, {}))[1]
    check("commit returns the asset id", r.get("ok") and r["value"]["imported"][0].get("asset_id"), r)

    # 9. Unknown names: a clear error.
    th = threading.Thread(target=call, args=({"objects": ["Nope"]},))
    th.start()
    wait(lambda: not th.is_alive(), timeout=15, pump=sl.handle_requests)
    r = result.get("r", (0, {}))[1]
    check("no matching objects is an error", not r.get("ok") and "No matching" in r.get("error", ""), r)

    # 10. Too many triangles: refused with a reason, nothing sent.
    bpy.ops.mesh.primitive_grid_add(x_subdivisions=120, y_subdivisions=120)
    grid = bpy.context.active_object
    grid.name = "BigGrid"
    for o in bpy.data.objects:
        o.select_set(o == grid)
    studio.take()
    sl.send("manual")
    wait(lambda: bool(sl.LINK.last_errors), timeout=5)
    check("over-limit mesh refused with a reason", any("20000 per mesh" in e for e in sl.LINK.last_errors),
          sl.LINK.last_errors)
    bpy.data.objects.remove(grid)

    # 11. "When Blender saves": live edits stay home, saving sends.
    studio.running = False
    saver = FakeStudio(13572, token("save"))
    saver.start()
    sl.prefs().port = 13572
    sl.prefs().token = token("save")
    check("switches to the save-mode Salt", wait(lambda: sl.LINK.config.get("sync") == "save"), sl.LINK.config)
    cube.select_set(True)
    touch(cube)
    _, seen = saver.wait_for(lambda c: c["type"] == "mesh", timeout=1.5, pump=sl.flush_live)
    check("live edits not sent in save mode", not [c for c in seen if c["type"] == "mesh"], len(seen))
    bpy.ops.wm.save_as_mainfile(filepath=f"{E2E}/test.blend")
    hits, _ = saver.wait_for(lambda c: c["type"] == "mesh")
    check("saving the .blend sends", bool(hits))
    # This Salt uses 2 studs per unit: the 2 m cube is about 4 studs.
    size = hits[0]["size"] if hits else [0, 0, 0]
    check("Salt's scale setting applies", 3.5 < size[0] < 4.5, size)

    saver.running = False
    bpy.ops.preferences.addon_disable(module="salt_link")
    check("disables cleanly", not sl.LINK.running)


try:
    main()
except Exception:
    traceback.print_exc()
    failed.append("exception")
print(f"\n{len(passed)} passed, {len(failed)} failed", flush=True)
if failed:
    print("FAILED: " + ", ".join(failed))
    sys.exit(1)
