"""Build the single-rig Mika outfit from a private copy of Mika_v21.blend."""

import math
import sys
from collections import defaultdict
from pathlib import Path

import bmesh
import bpy
from io_scene_fbx import data_types, encode_bin, parse_fbx
from mathutils.bvhtree import BVHTree

objects = bpy.data.objects
rig = objects["Mika_Rig"]
body = objects["Mika"]
work = Path(bpy.data.filepath).parent
output = Path(sys.argv[sys.argv.index("--") + 1]).resolve()


def select(active, *others):
    bpy.ops.object.select_all(action="DESELECT")
    for obj in (active, *others):
        obj.hide_set(False)
        obj.select_set(True)
    bpy.context.view_layer.objects.active = active


def smooth(a, b, x):
    t = min(1, max(0, (x - a) / (b - a)))
    return t * t * (3 - 2 * t)


def weld_shoulders():
    # Under is the matching skin cutout shipped inside Tee.fbx. Its three
    # borders still have the original topology but were inset under the cloth.
    cut = objects["Under"]
    cut.data.materials[0] = body.data.materials[0]
    split = len(body.data.vertices)
    select(body, cut)
    bpy.ops.object.join()
    bm = bmesh.new()
    bm.from_mesh(body.data)
    # v21 shifted the cutout in depth only. X/Z pairs uniquely identify
    # the border vertices, even at the two branch points in the armpits.
    border = [v for v in bm.verts if v.is_boundary]
    outer = [v for v in border if v.index < split]
    pairs = {v: min(outer, key=lambda p: (p.co.x - v.co.x)**2 + (p.co.z - v.co.z)**2)
             for v in border if v.index >= split}
    assert len(set(pairs.values())) == len(pairs) == len(outer) == 359
    bmesh.ops.weld_verts(bm, targetmap=pairs)
    assert not any(v.is_boundary for v in bm.verts)
    bm.to_mesh(body.data)
    bm.free()


def weights(obj):
    groups = obj.vertex_groups
    data = obj.data
    table = [{groups[w.group].name: w.weight for w in v.groups if w.weight} for v in data.vertices]
    for v in data.vertices:
        x, y, z = v.co
        side = ".L" if x > 0 else ".R"
        a = abs(x)
        if obj in (body, objects["Tee"]):
            # Use the same field on both sides of the sleeve, including its rim.
            if obj != body or 1.075 < z < 1.40 and .067 < a < .33:
                arm = smooth(.12, .225, a) * smooth(1.08, 1.18, z)
                collar = .6 * smooth(.07, .153, a) * smooth(1.18, 1.34, z) * (1 - arm)
                torso = 1 - arm - collar
                pelvis = 1 - smooth(.90, 1.095, z)
                chest = smooth(1.02, 1.215, z)
                hem = .23 * smooth(1.04, .895, z)
                table[v.index] = {"Chest": torso * chest, "Clavicle" + side: collar,
                                  "UpperArm" + side: arm, "Spine": torso * (1 - pelvis - chest),
                                  "Pelvis": torso * (pelvis - hem), "Breeze": hem}
            if obj == body and .265 < a < .49:
                forearm = smooth(-.075, .075, .66 * (a - .37) - .75 * (z - 1.11))
                table[v.index] = {"UpperArm" + side: 1 - forearm, "Forearm" + side: forearm}
            if obj == body and a > .46:
                along = .66 * (a - .55) - .75 * (z - .91)
                if along < .033:
                    palm = smooth(-.042, .032, along)
                    table[v.index] = {"Forearm" + side: 1 - palm, "Palm" + side: palm}
        elif obj == objects["Bob"]:
            # Sweep the fringe away from the eyelids without moving the crown.
            sweep = smooth(-.07, -.10, y) * smooth(1.635, 1.55, z) * smooth(.115, .044, a)
            v.co.x += .018 * sweep * max(-1, min(1, x / .027))
            v.co.z += .012 * sweep
            w = smooth(1.59, 1.415, z) * smooth(-.095, .04, y)
            tip = .36 * smooth(1.475, 1.41, z) * w
            table[v.index] = {"Head": 1 - w, "Locks": w - tip, "Ends": tip}

    if obj == body:
        # Diffuse over connected edges only. Nearby fingers must not borrow
        # weights from each other across the air gap.
        adjacent = defaultdict(list)
        for edge in data.edges:
            i, j = edge.vertices
            adjacent[i].append(j)
            adjacent[j].append(i)
        for _ in range(2):
            previous = table.copy()
            for v in data.vertices:
                if abs(v.co.x) < .46:
                    continue
                result = defaultdict(float)
                for i in adjacent[v.index]:
                    for bone, w in previous[i].items():
                        result[bone] += .36 * w / len(adjacent[v.index])
                for bone, w in previous[v.index].items():
                    result[bone] += .64 * w
                table[v.index] = result
    groups.clear()
    for i, row in enumerate(table):
        chosen = sorted(row.items(), key=lambda item: -item[1])[:4]
        total = sum(w for _, w in chosen)
        assert total > 0
        for name, w in chosen:
            if w:
                (groups.get(name) or groups.new(name=name)).add([i], w / total, "REPLACE")


def make_face(head):
    # The old expression controls are shape keys, which RVE doesn't import.
    # Build curved, layered patches directly on the cheek/forehead surface.
    data = head.data
    skin = BVHTree.FromPolygons([v.co for v in data.vertices],
                                [p.vertices[:] for p in data.polygons if p.material_index == 1])
    select(rig)
    bpy.ops.object.mode_set(mode="EDIT")
    bones = rig.data.edit_bones

    def control(name, origin):
        b = bones.new(name)
        b.parent = bones["Head"]
        b.head = origin
        b.tail = (origin[0], origin[1], origin[2] + .015)

    for sign, side in ((1, ".L"), (-1, ".R")):
        control("Blink" + side, (sign * .046, .23, 1.507))
        control("Gaze" + side, (0, .005, 1.535))
        control("Brow" + side, (sign * .045, -.018, 1.566))
        control("Smile" + side, (sign * .016, -.041, 1.498))
    control("Jaw", (0, -.027, 1.504))
    bpy.ops.object.mode_set(mode="OBJECT")

    vertices, faces, materials, groups = [], [], [], defaultdict(list)

    def strip(material, center, width, height, depth, influences, steps=32):
        start = len(vertices)
        for i in range(steps + 1):
            t = 2 * i / steps - 1
            x = center + t * width
            for row, z in enumerate(height(t)):
                y = skin.ray_cast((x, -.2, z), (0, 1, 0))[0].y - depth
                row_weights = influences(x, y, z, row)
                row_weights["Head"] = 1 - sum(row_weights.values())
                for bone, weight in row_weights.items():
                    if weight > 0:
                        groups[bone].append((len(vertices), weight))
                vertices.append((x, y, z))
            if i:
                j = start + 2 * i
                faces.append((j - 2, j, j + 1, j - 1))
                materials.append(data.materials.find(material))

    for sign, side in ((1, ".L"), (-1, ".R")):
        cx = sign * .046

        def base(t):
            return 1.525 + .003 * t * t + sign * .0018 * t

        def top(t):
            return base(t) + .022 * (1 - t * t) ** .7 + .0001

        # At X=0.20 the upper lid reaches the lower edge. Weight by actual
        # distance to the hinge so the outer corner closes at the same time.
        def lid(x, y, z, row, gaze=0, lash=False):
            target = base((x - cx) / .027) + (.0025 * row if lash else 0)
            drop = (.23 - y) * math.sin(.20) + (z - 1.507) * (1 - math.cos(.20))
            return {"Blink" + side: max(0, (z - target) / drop), "Gaze" + side: gaze}

        strip("porcelain", cx, .027, lambda t: (base(t), top(t)), .0012, lid)
        for material, dx, z, rx, rz, depth in (
                ("ink", 0, 1.5362, .0105, .0096, .0017),
                ("Iris", 0, 1.5362, .0097, .0089, .0020),
                ("Honey", 0, 1.5332, .0076, .0060, .0023),
                ("Pupil", 0, 1.5372, .0061, .0067, .0026),
                ("Glint", -.0036, 1.541, .0029, .0029, .0030),
                ("Glint", .0042, 1.531, .0013, .0013, .0030)):
            def oval(t):
                h = rz * math.sqrt(max(.00001, 1 - t * t))
                return z - h, z + h
            strip(material, cx + dx - sign * .0046, rx, oval, depth,
                  lambda x, y, z, row: lid(x, y, z, row, .45), 24)

        strip("ink", cx, .027, lambda t: (top(t) - .001, top(t) + .0036 - sign * t * .0008),
              .0036, lambda x, y, z, row: lid(x, y, z, row, lash=True))
        strip("ink", cx, .027, lambda t: (base(t) - .0014, base(t) + .0001),
              .0036, lambda *args: {})
        strip("umber", cx, .022, lambda t: (1.563 + .004 * (1 - t*t),
              1.564 + .0065 * (1 - t*t) - sign * .0009 * t),
              .002, lambda *args: {"Brow" + side: 1})

    def mouth(x, y, z, row):
        corner = smooth(.001, .017, abs(x))
        return {"Smile.L" if x > 0 else "Smile.R": corner, "Jaw": (1 - row) * (1 - corner)}

    strip("Lip", 0, .017, lambda t: (1.474 + .002 * t*t, 1.476 + .0004 * t*t), .0014, mouth)
    strip("petal", 0, .012, lambda t: (1.473 + .0017 * t*t, 1.474 + .0009 * t*t),
          .0017, lambda x, y, z, row: mouth(x, y, z, 0))
    mesh = bpy.data.meshes.new("Features")
    mesh.from_pydata(vertices, [], faces)
    features = bpy.data.objects.new("Features", mesh)
    bpy.context.collection.objects.link(features)
    for mat in data.materials:
        mesh.materials.append(mat)
    for polygon, index in zip(mesh.polygons, materials):
        assert index >= 0
        polygon.material_index = index
        polygon.use_smooth = True
    for name, rows in groups.items():
        group = features.vertex_groups.new(name=name)
        for i, value in rows:
            group.add([i], value, "REPLACE")
    return features


def prepare_materials():
    # One lighting response over the reunited skin. In particular, never
    # apply the old directional BodyAO to arm/leg or cutout UV islands.
    colors = {"skin": (.95, .68, .53), "ink": (.023, .006, .012),
              "Lip": (.19, .025, .045), "petal": (.63, .20, .17)}
    images = {"face": "face_albedo", "denim": "DenimColor.png", "milk.001": "CottonColor.png",
              "cocoa": "cocoa_albedo", "copper": "copper_albedo", "umber": "umber_albedo"}
    for name in ("MikaBody", "MikaHead"):
        obj = objects[name]
        select(obj)
        bpy.ops.object.material_slot_remove_unused()
        for mat in obj.data.materials:
            tree = mat.node_tree
            tree.nodes.clear()
            bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
            tree.links.new(bsdf.outputs[0], tree.nodes.new("ShaderNodeOutputMaterial").inputs[0])
            color = colors.get(mat.name, mat.diffuse_color[:3])
            bsdf.inputs["Base Color"].default_value = (*color, 1)
            bsdf.inputs["Roughness"].default_value = .76 if mat.name in ("denim", "milk.001") else .61
            bsdf.inputs["Specular IOR Level"].default_value = .22
            if mat.name in images:
                image = bpy.data.images[images[mat.name]]
                size = 512 if mat.name in ("denim", "milk.001", "face") else 256
                image.scale(size, size)
                image.filepath_raw = str(work / (mat.name + ".png"))
                image.file_format = "PNG"
                image.save()
                node = tree.nodes.new("ShaderNodeTexImage")
                node.image = bpy.data.images.load(image.filepath_raw)
                tree.links.new(node.outputs[0], bsdf.inputs["Base Color"])


def assemble():
    rig.animation_data_clear()
    rig.data.pose_position = "REST"
    for name in ("Mika", "Under", "BaseTop", "Bob", "Tee", "Classic", "Sneakers"):
        objects[name].animation_data_clear()
    # v21 keeps expression overlays after the last hand vertex.
    assert len(body.data.vertices) == 15605
    body.shape_key_clear()
    bm = bmesh.new()
    bm.from_mesh(body.data)
    bmesh.ops.delete(bm, geom=[v for v in bm.verts if v.index >= 12183], context="VERTS")
    bm.to_mesh(body.data)
    bm.free()
    weld_shoulders()
    # In v21 the first 3368 vertices are the skull and ears.
    select(body)
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="DESELECT")
    bpy.ops.object.mode_set(mode="OBJECT")
    for v in body.data.vertices:
        v.select = v.index < 3368
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.separate(type="SELECTED")
    bpy.ops.object.mode_set(mode="OBJECT")
    head = next(obj for obj in bpy.context.selected_objects if obj != body)
    head.vertex_groups.clear()
    head.vertex_groups.new(name="Head").add(list(range(len(head.data.vertices))), 1, "REPLACE")
    features = make_face(head)
    tee = objects["Tee"]
    # Relax the folded triangles of the low neckline before adding thickness.
    bm = bmesh.new()
    bm.from_mesh(tee.data)
    shoulder = [v for v in bm.verts if .092 < v.co.x < .265 and v.co.z > 1.238]
    for _ in range(4):
        bmesh.ops.smooth_vert(bm, verts=shoulder, factor=.42,
                              use_axis_x=True, use_axis_y=True, use_axis_z=True)
    bm.to_mesh(tee.data)
    bm.free()
    for obj in (body, objects["Tee"], objects["Bob"]):
        weights(obj)

    select(tee)
    bpy.ops.object.modifier_move_up(modifier="Cotton edge")
    bpy.ops.object.modifier_apply(modifier="Cotton edge")
    select(head, features, objects["Bob"])
    bpy.ops.object.join()
    # Keep the strip bridging shirt and shorts. The rest of BaseTop would
    # overlap the outfit, particularly in the crouch pose.
    waist = objects["BaseTop"]
    waist.data.materials[0] = body.data.materials[0]
    bm = bmesh.new()
    bm.from_mesh(waist.data)
    bmesh.ops.delete(bm, geom=[v for v in bm.verts if v.co.z > 1.03], context="VERTS")
    bm.to_mesh(waist.data)
    bm.free()
    select(body, tee, waist, objects["Sneakers"], objects["Classic"])
    bpy.ops.object.join()
    body.name = body.data.name = "MikaBody"
    head.name = head.data.name = "MikaHead"
    prepare_materials()
    select(rig, body, head)


def portable(source, target):
    # Blender writes the host path even with embedded textures. Re-encode
    # string fields using Blender's own FBX codec, preserving all curve data.
    root, version = parse_fbx.parse(str(source))
    writers = {tag: "add_" + key.lower() for key, tag in vars(data_types).items()
               if key.isupper() and isinstance(tag, int)}

    def convert(element):
        node = encode_bin.FBXElem(element.id)
        for tag, value in zip(element.props_type, element.props):
            if tag == ord("S") and (b":\\" in value or value.startswith(b"/")):
                value = value.replace(b"\\", b"/").split(b"/")[-1]
            getattr(node, writers[tag])(value)
        node.elems.extend(convert(child) for child in element.elems)
        return node

    encode_bin.write(str(target), convert(root), version)


assemble()
output.mkdir(parents=True, exist_ok=True)
model = work / "Outfit.fbx"
bpy.ops.export_scene.fbx(filepath=str(model), use_selection=True, apply_scale_options="FBX_SCALE_UNITS",
                         use_armature_deform_only=True, add_leaf_bones=False, bake_anim=False,
                         path_mode="COPY", embed_textures=True)
portable(model, output / "Mika.fbx")
(output / "motions").mkdir(exist_ok=True)
names = ["idle", "low", "brace", "launch", "fall"]
names += [f"{mode}_{direction}" for mode in ("walk", "run", "crouch")
          for direction in ("f", "fr", "r", "br", "b", "bl", "l", "fl")]
for name in names:
    source = work / "motions" / (name + ".fbx")
    portable(source, output / "motions" / source.name)
