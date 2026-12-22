# Builds the Alfa 1a test scene: Cycles on CPU, everything inside the .blend.
import bpy, math, sys
bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.render.engine = 'CYCLES'
scene.cycles.device = 'CPU'
scene.cycles.samples = 64
scene.cycles.use_denoising = False
scene.render.resolution_x, scene.render.resolution_y = 640, 360
scene.render.resolution_percentage = 100
scene.frame_start, scene.frame_end = 1, 24

def material(name, color, rough=0.4, metal=0.0):
    m = bpy.data.materials.new(name); m.use_nodes = True
    p = m.node_tree.nodes["Principled BSDF"]
    p.inputs["Base Color"].default_value = (*color, 1)
    p.inputs["Roughness"].default_value = rough
    p.inputs["Metallic"].default_value = metal
    return m

bpy.ops.mesh.primitive_plane_add(size=20)
bpy.context.object.data.materials.append(material("floor", (0.8, 0.8, 0.75), 0.6))
bpy.ops.mesh.primitive_monkey_add(location=(0, 0, 1.2))
monkey = bpy.context.object
monkey.modifiers.new("subsurf", 'SUBSURF').levels = 2
bpy.ops.object.shade_smooth()
monkey.data.materials.append(material("gold", (1.0, 0.7, 0.2), 0.25, 1.0))
for i, color in enumerate([(0.8, 0.1, 0.1), (0.1, 0.5, 0.8), (0.2, 0.7, 0.2)]):
    angle = i * 2 * math.pi / 3
    bpy.ops.mesh.primitive_uv_sphere_add(radius=0.6, location=(3 * math.cos(angle), 3 * math.sin(angle), 0.6))
    bpy.ops.object.shade_smooth()
    bpy.context.object.data.materials.append(material(f"ball{i}", color, 0.1))
bpy.ops.object.light_add(type='SUN', location=(4, -4, 8))
bpy.context.object.data.energy = 3
bpy.ops.object.light_add(type='AREA', location=(-3, 3, 4))
bpy.context.object.data.energy = 300
world = bpy.data.worlds.new("world"); scene.world = world; world.use_nodes = True
world.node_tree.nodes["Background"].inputs["Color"].default_value = (0.05, 0.07, 0.1, 1)

# The camera orbits the monkey once over the 24 frames.
bpy.ops.object.empty_add(location=(0, 0, 1))
pivot = bpy.context.object
bpy.ops.object.camera_add(location=(0, -8, 3.5))
camera = bpy.context.object
camera.parent = pivot
track = camera.constraints.new('TRACK_TO'); track.target = monkey
scene.camera = camera
for frame, turn in [(1, 0.0), (25, 2 * math.pi)]:
    pivot.rotation_euler = (0, 0, turn)
    pivot.keyframe_insert("rotation_euler", frame=frame)
for fcurve in pivot.animation_data.action.fcurves:
    for point in fcurve.keyframe_points:
        point.interpolation = 'LINEAR'

bpy.ops.wm.save_as_mainfile(filepath=sys.argv[-1])
print("saved", sys.argv[-1])
