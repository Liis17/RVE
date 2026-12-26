"""Headless round-trip checks for the shipped FBX outfit and the original clip set."""

import sys
from pathlib import Path

import bpy
from io_scene_fbx import parse_fbx

bundle, source = map(Path, sys.argv[sys.argv.index("--") + 1:])


def parse(path, portable=True):
    root, version = parse_fbx.parse(str(path))
    assert version == 7400
    if portable:
        pending = [root]
        while pending:
            item = pending.pop()
            for tag, value in zip(item.props_type, item.props):
                if tag == ord("S"):
                    assert b":\\" not in value and b":/" not in value and not value.startswith(b"/"), path
            pending.extend(item.elems)
    return {e.id: e.elems for e in root.elems}


model = bundle / "Mika.fbx"
scene = parse(model)
videos = [e for e in scene[b"Objects"] if e.id == b"Video"]
assert len(videos) == 6
for video in videos:
    assert next(e.props[0] for e in video.elems if e.id == b"Content").startswith(b"\x89PNG")

bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.fbx(filepath=str(model), use_image_search=False)
objects = bpy.data.objects
assert set(objects.keys()) == {"Mika_Rig", "MikaHead", "MikaBody"}
rig = objects["Mika_Rig"]
bones = rig.data.bones
assert len(bones) == 56
head = objects["MikaHead"]
head_bones = {"Head", *(b.name for b in bones["Head"].children_recursive)}
for obj in (head, objects["MikaBody"]):
    assert obj.find_armature() == rig
    for vertex in obj.data.vertices:
        assert 1 <= len(vertex.groups) <= 4
        assert abs(sum(w.weight for w in vertex.groups) - 1) < .00001
        for weight in vertex.groups:
            bone = obj.vertex_groups[weight.group].name
            assert bone in bones and (bone in head_bones) == (obj == head), bone
assert abs(max(v.co.z for v in head.data.vertices) - 1.713) < .001

# Both pupils must move in the same direction. The white patches should
# collapse onto their curved lower edges without a hole at either corner.
def patch(name, sign):
    evaluated = head.evaluated_get(bpy.context.evaluated_depsgraph_get()).data
    index = evaluated.materials.find(name)
    return [evaluated.vertices[i].co.copy() for p in evaluated.polygons if p.material_index == index
            for i in p.vertices if evaluated.vertices[i].co.x * sign > 0]


for side, sign in ((".L", 1), (".R", -1)):
    gaze = rig.pose.bones["Gaze" + side]
    gaze.rotation_mode = "XYZ"
    neutral = patch("Pupil", sign)
    for direction in (-1, 1):
        gaze.rotation_euler = (.04 * direction, .11 * direction, 0)
        bpy.context.view_layer.update()
        aimed = patch("Pupil", sign)
        assert len(aimed) == len(neutral) > 0
        assert all(direction * (b.x - a.x) > .003 and direction * (b.z - a.z) < -.001
                   for a, b in zip(neutral, aimed))
    gaze.rotation_euler = (0, 0, 0)
    blink = rig.pose.bones["Blink" + side]
    blink.rotation_mode = "XYZ"
    blink.rotation_euler.x = .20
    bpy.context.view_layer.update()
    closed = patch("porcelain", sign)
    assert len(closed) > 0 and max(v.z for v in closed) - min(v.z for v in closed) < .006

motions = list((bundle / "motions").glob("*.fbx"))
assert len(motions) == 29
for path in motions:
    original = parse(source / path.name, portable=False)
    exported = parse(path)
    for section in (b"GlobalSettings", b"Objects", b"Connections", b"Takes"):
        assert exported[section] == original[section], (path, section)
    animated = {e.props[1].split(b"\0")[0].decode() for e in exported[b"Objects"]
                if e.id == b"Model" and e.props[2] == b"LimbNode"}
    assert len(animated) == 47 and animated <= set(bones.keys()), path

print("PASS: 1 rig, 56 bones, 2 disjoint skin sets, 6 PNGs, gaze, blink and 29 original motions")
