#!/usr/bin/env python3
"""Turns the sources of the "Open ..." plug-ins (https://github.com/hamelatoire-plugins, GPL-3.0-or-later) into the ones
Orion-Studio comes with: Orion-Studio's logo and a name without "Open" in their windows, and no update check. Their sound,
their ids and their authors stay. The result stays under the GPL: whoever gets the plug-ins can get this script with it.

    orion.py <folder with the clones> <new folder for the changed sources>
"""
import pathlib
import re
import shutil
import sys

HERE = pathlib.Path(__file__).parent
BRAND = '''//! Orion-Studio's logo before the plug-in's name. Added for Orion-Studio; the rest of the plug-in is hamelatoire's.

const SIDE: usize = 64;
/// Its pixels, with their colours multiplied by their opacity.
const LOGO: &[u8; SIDE * SIDE * 4] = include_bytes!("orion-logo.rgba");

pub fn logo(ui: &mut egui::Ui) {
    let id = egui::Id::unique("orion logo");
    let kept = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
    let texture = kept.unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_premultiplied([SIDE, SIDE], LOGO);
        let made = ui.ctx().load_texture("orion logo", image, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, made.clone()));
        made
    });
    ui.image((texture.id(), egui::vec2(24.0, 24.0)));
}
'''

# These came later: nobody has presets of theirs in a folder of the old name.
NEW = ("Auto Pitch", "Pitch Shifter")


def block(text, start):
    """The end of the item that starts at `start`: after the brace that closes it."""
    depth = 0
    for i in range(text.index("{", start), len(text)):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return i + 1
    raise ValueError("no end")


def without_updates(name, editor):
    if "update_check" not in editor:
        return editor
    title = name.upper()
    at = editor.index("fn update_menu(")
    start = editor.rindex("\n\n", 0, at) + 1
    editor = editor[:start] + editor[block(editor, at):].lstrip("\n")
    drop = [
        r"^use crate::update_check::.*;\n",
        r"^ *(?:pub )?updates: (?:Updates::new\(\)|&mut Updates|Updates),\n",
        r"^ *self\.updates\.start\(\);\n",
        r"^ *let updates = &mut self\.updates;\n",
        r"^ *ui\.with_layout\([^\n]*update_menu\(ui, updates\)\);\n",
        r"^ *update_menu\(&mut (?:ui\.new_child|child)[^\n]*;\n",
        r"^ *let mut child = ui\.new_child\([^\n]*foot\.shrink2[^\n]*;\n",
        r"^ *let (?:foot|layout) = [^\n]*(?:side\.bottom\(\) - 28\.0|centered_and_justified)[^\n]*;\n",
        r"^ *let corner = Rect::from_min_size\(history_rect[^\n]*;\n",
        r"^ *let corner = Rect::from_min_max\([^\n]*UPDATE_MENU_WIDTH[^\n]*;\n",
        r"^ *let layout = egui::Layout::right_to_left\(egui::Align::Max\);\n",
        r"^/// The update menu's width[^\n]*\nconst UPDATE_MENU_WIDTH[^\n]*\n\n",
        r"^ *// In the scale panel's free corner[^\n]*\n",
        r"^ *// (?:The update menu \(ADR 0017\)|there is room for it at every|In the history's corner|The title is the update menu)[^\n]*\n",
        r"^ */// The (?:opt-in update (?:check|notice)|header's update menu)[^\n]*\n",
    ]
    if name == "Chorus":
        shown = f'ui.label(RichText::new("OPEN {title}").size(17.0).strong().color(Color32::from_gray(225)));'
        editor = editor.replace("update_menu(ui, updates);", shown)
    else:
        drop.append(r"^ *update_menu\(ui, updates\);\n")
    for line in drop:
        editor = re.sub(line, "", editor, flags=re.M)
    for gone in (", &mut self.updates", ", updates: &mut Updates", ", updates"):
        editor = editor.replace(gone, "")
    return editor


def change(src, out):
    shutil.copytree(src, out, ignore=shutil.ignore_patterns(".git", "target"), dirs_exist_ok=True)
    lib = (out / "src/lib.rs").read_text()
    name = re.search(r'const NAME: &\'static str = "Open ([^"]+)";', lib)[1]
    editor = (out / "src/editor.rs").read_text()
    # Presets the user saved are in a folder of the old name: they are still found.
    editor = re.sub(r"(PresetMenu::new\(\s*)\w+::NAME", rf'\1"Open {name}"', editor)
    editor = without_updates(name, editor)
    title = re.search(r"\n( *)ui\.label\(\s*(?:egui::)?RichText::new\(\"(?:OPEN|Open) " + re.escape(name) + '"', editor, re.I)
    editor = editor[: title.start() + 1] + f"{title[1]}crate::orion::logo(ui);\n" + editor[title.start() + 1 :]
    editor = re.sub(r'"(?:OPEN|Open) (' + re.escape(name) + ')"', r'"\1"', editor, flags=re.I)
    editor = editor.replace(f'PresetMenu::new("{name}"', f'PresetMenu::new("Open {name}"')
    editor = re.sub(r'(PresetMenu::new\(\s*)"(?!Open )', r'\1"Open ', editor)
    if name in NEW:
        editor = editor.replace(f'PresetMenu::new("Open {name}"', f'PresetMenu::new("{name}"')
    # With the logo these two headers are too full for the width of their window.
    if name == "Limiter":
        editor, n = re.subn(r"\n *ui\.label\(\s*RichText::new\(\"Brickwall[^;]*;", "", editor)
        assert n == 1
    if name == "Reverb":
        editor = editor.replace('"no host tempo (120 BPM)"', '"120 BPM"').replace("ui.add_space(20.0);", "ui.add_space(10.0);")
    (out / "src/editor.rs").write_text(editor)
    lib = lib.replace(f'"Open {name}"', f'"{name}"', 1).replace("pub mod update_check;\n", "")
    lib = re.sub(r"^(\s*(?:pub )?mod \w+;)", r"mod orion;\n\1", lib, count=1, flags=re.M)
    (out / "src/lib.rs").write_text(lib)
    (out / "src/orion.rs").write_text(BRAND)
    shutil.copy(HERE / "orion-logo.rgba", out / "src/orion-logo.rgba")
    for gone in ("src/update_check.rs", "src/main.rs", "Cargo.lock"):
        (out / gone).unlink(missing_ok=True)
    # Their framework as its authors publish it on crates.io, and no app of its own.
    cargo = (out / "Cargo.toml").read_text()
    cargo = re.sub(r'^nice-plug = \{[^\n]*', 'nice-plug = { version = "=0.4.2", features = ["assert_process_allocs"] }', cargo, flags=re.M)
    cargo = re.sub(r"^nice-plug-egui = [^\n]*", 'nice-plug-egui = "=0.6.0"', cargo, flags=re.M)
    cargo = re.sub(r"\[\[bin\]\]\nname = [^\n]*\npath = [^\n]*\n", "", cargo)
    cargo = re.sub(r"^members = .*", "members = []", cargo, flags=re.M)
    cargo = re.sub(r"(?:^#[^\n]*update check[^\n]*\n)?^ureq = [^\n]*\n", "", cargo, flags=re.M | re.I)
    (out / "Cargo.toml").write_text(cargo)
    print(name)


if __name__ == "__main__":
    clones, made = map(pathlib.Path, sys.argv[1:3])
    for one in sorted(clones.glob("open-*")):
        change(one, made / one.name)
