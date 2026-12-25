# Written by Fusion: "Accelerate with Fusion" in its Application library.
# Unticking it there deletes this file. F12 and Blender's own render do not change.
import datetime, os, subprocess, tempfile

import bpy  # type: ignore  # only exists inside Blender

# Fusion fills these in when it writes the file (accelerate.rs).
FUSION = "@FUSION@"
DATA_DIR = "@DATA_DIR@"
SAY: dict = {"@SAY@": ""}

_running: dict = {"process": None, "log": None, "out": None}


def _tail():
    try:
        with open(_running["log"], encoding="utf-8", errors="replace") as log:
            lines = [line.strip() for line in log if line.strip()]
        return lines[-1] if lines else ""
    except OSError:
        return ""


def _show(text):
    for window in bpy.context.window_manager.windows:
        window.workspace.status_text_set(text)


def _tell(text, icon):
    def draw(menu, _context):
        for line in text.splitlines():
            menu.layout.label(text=line)

    if bpy.context.window_manager.windows:
        with bpy.context.temp_override(window=bpy.context.window_manager.windows[0]):
            bpy.context.window_manager.popup_menu(draw, title="Fusion", icon=icon)


def _follow():
    code = _running["process"].poll()
    if code is None:
        _show(f"Fusion: {_tail()}")
        return 1.0
    _show(None)
    _running["process"] = None
    if code == 0 and os.path.isdir(_running["out"]):
        _tell(f"{SAY['done']}\n{_running['out']}", "CHECKMARK")
    else:
        _tell(f"{SAY['failed']}\n{_tail()}\n{_running['log']}", "ERROR")
    return None


class FUSION_OT_render(bpy.types.Operator):
    bl_idname = "fusion.render"
    bl_label = SAY["button"]
    bl_description = SAY["about"]

    def execute(self, context):
        if _running["process"] is not None:
            self.report({"WARNING"}, SAY["busy"])
            return {"CANCELLED"}
        # What is sent is the file: never save over the user's without asking.
        if not bpy.data.filepath or bpy.data.is_dirty:
            self.report({"WARNING"}, SAY["save"])
            return {"CANCELLED"}
        scene = context.scene
        if scene.frame_step != 1:
            self.report({"WARNING"}, SAY["step"])
            return {"CANCELLED"}
        now = datetime.datetime.now().strftime("%Y-%m-%d-%H%M%S")
        _running["out"] = f"{os.path.splitext(bpy.data.filepath)[0]}-fusion-{now}"
        _running["log"] = os.path.join(tempfile.gettempdir(), f"fusion-render-{os.getuid()}-{now}.log")
        command = [
            FUSION, "render", bpy.data.filepath, "--data-dir", DATA_DIR,
            "--frames", f"{scene.frame_start}-{scene.frame_end}",
            "--blender", bpy.app.binary_path, "--out", _running["out"],
        ]
        try:
            with open(_running["log"], "x", encoding="utf-8") as log:
                # Its own session: closing Blender does not stop it.
                _running["process"] = subprocess.Popen(
                    command, stdin=subprocess.DEVNULL, stdout=log,
                    stderr=subprocess.STDOUT, start_new_session=True,
                )
        except OSError as error:
            self.report({"ERROR"}, f"{SAY['failed']} {error}")
            return {"CANCELLED"}
        bpy.app.timers.register(_follow, first_interval=0.5, persistent=True)
        self.report({"INFO"}, SAY["started"])
        return {"FINISHED"}


def _menu(self, _context):
    self.layout.separator()
    self.layout.operator(FUSION_OT_render.bl_idname, icon="RENDER_ANIMATION")


def register():
    bpy.utils.register_class(FUSION_OT_render)
    bpy.types.TOPBAR_MT_render.append(_menu)


def unregister():
    bpy.types.TOPBAR_MT_render.remove(_menu)
    bpy.utils.unregister_class(FUSION_OT_render)
