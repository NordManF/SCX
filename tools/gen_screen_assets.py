#!/usr/bin/env python3
"""Generates the 16 SCX mirror-screen effect slots (placeholder TGA + .rend +
EffectSets/SCXScreen.json) in scx/screen-src.

Each slot has a unique placeholder colour that scxbridge.dll decodes at
CreateTexture2D time to learn which slot a GPU texture belongs to:
  RGB = (255, 16 + 15 * slot, 191), alpha 255.
TextureList[1] is the original Pixel.rend glow_asg.png mask (soft glow,
no specular) so the screen looks like the old pixel effects.
The placeholder is tiny (64x64 solid) — the DLL replaces it with a 1024x1024
DEFAULT-usage texture and uploads live frames into it.
"""
import os
import shutil

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(os.path.dirname(HERE), "screen-src")
SLOTS = 16
SIZE = 64

REND = """{
	"lodList": [
		{
			"mesh": "$CONTENT_DATA/Objects/Mesh/Displays/Pixel.obj",
			"subMeshList": [
				{
					"material": "DifAsg",
					"textureList": [
						"$CONTENT_DATA/Objects/Textures/scx_screen_%d.tga",
						"$CONTENT_DATA/Objects/Textures/glow_asg.png"
					]
				}
			]
		}
	]
}
"""

EFFECT = """	"ScrapComputers - SCXScreen_%d":
	{
		"effectList":
		[
			{
				"name": "$CONTENT_DATA/Renderable/scx_screen_%d.rend",
				"type": "renderable"
			}
		],
		"parameterList":
		{
			"renderableColor": "ffffffff"
		},
		"maxInstances": 2147483647
	}"""


def write_tga(path, g):
    w = h = SIZE
    hdr = bytearray([0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0])
    hdr += w.to_bytes(2, "little") + h.to_bytes(2, "little")
    hdr += bytes([32, 0x20])  # 32bpp, top-left
    px = bytes([191, g, 255, 255])  # BGRA: R=255 G=g B=191 A=255
    with open(path, "wb") as f:
        f.write(hdr)
        f.write(px * (w * h))


def main():
    tex_dir = os.path.join(SRC, "Objects", "Textures")
    rend_dir = os.path.join(SRC, "Renderable")
    eff_dir = os.path.join(SRC, "Effects", "Database", "EffectSets")
    os.makedirs(tex_dir, exist_ok=True)
    os.makedirs(rend_dir, exist_ok=True)
    os.makedirs(eff_dir, exist_ok=True)
    # drop the old single-slot assets
    for old in [
        os.path.join(tex_dir, "scx_screen.tga"),
        os.path.join(rend_dir, "scx_screen.rend"),
    ]:
        if os.path.isfile(old):
            os.remove(old)
            print("removed", old)
    for slot in range(SLOTS):
        g = 16 + 15 * slot
        write_tga(os.path.join(tex_dir, "scx_screen_%d.tga" % slot), g)
        with open(os.path.join(rend_dir, "scx_screen_%d.rend" % slot), "w",
                  encoding="utf-8", newline="\n") as f:
            f.write(REND % (slot,))
    body = ",\n".join(EFFECT % (i, i) for i in range(SLOTS))
    with open(os.path.join(eff_dir, "SCXScreen.json"), "w",
              encoding="utf-8", newline="\n") as f:
        f.write("{\n" + body + "\n}\n")
    print("generated", SLOTS, "screen slots in", SRC)


if __name__ == "__main__":
    main()
