"""Deterministic foliage artwork. Run with Python 3 from any directory."""
from pathlib import Path
import struct
import zlib

assets = Path(__file__).resolve().parent / "Assets"
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

rows = bytearray()
for y in range(128):
    rows.append(0)
    for x in range(128):
        blade = False
        for base, lean, height in [(15, -10, 92), (35, 16, 112), (61, -12, 120), (84, 20, 104), (110, -15, 82)]:
            t = (127 - y) / height
            if 0 <= t <= 1 and abs(x - (base + lean * t * t)) < 4 * (1 - t) + 0.4:
                blade = True
        rows.extend((42 + y // 5, 105 + y // 3, 24, 255 if blade else 0))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", 128, 128, 8, 6, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")
(assets / "terrain/hills.layers/grass.png").write_bytes(png)
# An irregular low-poly crown, rooted at y=0; opaque green FBX material.
(assets / "models/bush.fbx").write_text('''; FBX 7.4.0 project file
FBXHeaderExtension: { FBXHeaderVersion: 1003
 FBXVersion: 7400
}
GlobalSettings: { Version: 1000
 Properties70: { P: "UnitScaleFactor", "double", "Number", "",100
 }
}
Objects: {
 Geometry: 1000, "Geometry::Bush", "Mesh" {
  Vertices: *21 { a: 0,0,0,-0.65,0.45,0,0,0.4,-0.6,0.7,0.5,0,0,0.45,0.65,-0.1,1.2,0,0.25,0.8,0.2
  }
  PolygonVertexIndex: *30 { a: 0,2,-2,0,3,-3,0,4,-4,0,1,-5,1,2,-6,2,3,-6,3,6,-6,3,4,-7,4,5,-7,4,1,-6
  }
  LayerElementMaterial: 0 { Version: 101
   Name: ""
   MappingInformationType: "AllSame"
   ReferenceInformationType: "IndexToDirect"
   Materials: *1 { a: 0
   }
  }
  Layer: 0 { Version: 100
   LayerElement: { Type: "LayerElementMaterial"
    TypedIndex: 0
   }
  }
 }
 Model: 2000, "Model::Bush", "Mesh" { Version: 232
 }
 Material: 3000, "Material::Leaves", "" { Version: 102
  ShadingModel: "lambert"
  Properties70: { P: "DiffuseColor", "Color", "", "A",0.12,0.36,0.055
  }
 }
}
Connections: {
 C: "OO",1000,2000
 C: "OO",2000,0
 C: "OO",3000,2000
}
''', encoding="utf-8")
