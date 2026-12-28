#!/usr/bin/env python3
"""Generate clean-room DML-COORDINATE calibration fixtures 27-29 (#10794).

Builds three minimal, deterministic OOXML packages from our own synthetic
parts — no Microsoft Office theme, no VML/o:gfxdata blob, no docProps
application or personal metadata — that are byte-identical in every part
except the a:arcTo wR/hR attributes under test in word/document.xml:

  27-dml-integer-control.docx     integer radii in both mc:Choice and mc:Fallback
  28-dml-fractional.docx          fractional radii in selected mc:Choice (Requires="wps")
  29-dml-fallback-fractional.docx fractional radii in unselected mc:Fallback

Pure Python 3 stdlib, deterministic output (fixed ZIP timestamps, Unix
create_system=3, fixed permissions, fixed entry order, standard zlib
deflate). Runs construction invariants on every build.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

DEFAULT_OUT = Path(__file__).resolve().parent / "calibration"

FIXED_ZIP_DT = (1980, 1, 1, 0, 0, 0)
INTEGER_RADIUS = "407"
FRACTIONAL_RADIUS = "407.666666666667"

W_NS = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
MC_NS = "http://schemas.openxmlformats.org/markup-compatibility/2006"
WP_NS = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
A_NS = "http://schemas.openxmlformats.org/drawingml/2006/main"
WPS_NS = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
CT_NS = "http://schemas.openxmlformats.org/package/2006/content-types"
REL_NS = "http://schemas.openxmlformats.org/package/2006/relationships"
R_REL_BASE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

CONTENT_TYPES = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    f'<Types xmlns="{CT_NS}">'
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
    '<Default Extension="xml" ContentType="application/xml"/>'
    '<Override PartName="/word/document.xml" '
    'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
    '<Override PartName="/word/settings.xml" '
    'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>'
    '<Override PartName="/word/styles.xml" '
    'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>'
    "</Types>\n"
)

ROOT_RELS = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    f'<Relationships xmlns="{REL_NS}">'
    f'<Relationship Id="rId1" Type="{R_REL_BASE}/officeDocument" Target="word/document.xml"/>'
    "</Relationships>\n"
)

DOC_RELS = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    f'<Relationships xmlns="{REL_NS}">'
    f'<Relationship Id="rId1" Type="{R_REL_BASE}/settings" Target="settings.xml"/>'
    f'<Relationship Id="rId2" Type="{R_REL_BASE}/styles" Target="styles.xml"/>'
    "</Relationships>\n"
)

SETTINGS = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    f'<w:settings xmlns:w="{W_NS}">'
    "<w:compat>"
    '<w:compatSetting w:name="compatibilityMode" '
    'w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>'
    "</w:compat>"
    "</w:settings>\n"
)

STYLES = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    f'<w:styles xmlns:w="{W_NS}">'
    '<w:style w:type="paragraph" w:default="1" w:styleId="Normal">'
    '<w:name w:val="Normal"/>'
    "</w:style>"
    "</w:styles>\n"
)


def _drawing_xml(doc_pr_id: int, shape_name: str, radius: str) -> str:
    return (
        "<w:drawing>"
        '<wp:inline distT="0" distB="0" distL="0" distR="0">'
        '<wp:extent cx="914400" cy="914400"/>'
        '<wp:effectExtent l="0" t="0" r="0" b="0"/>'
        f'<wp:docPr id="{doc_pr_id}" name="{shape_name}"/>'
        "<wp:cNvGraphicFramePr/>"
        "<a:graphic>"
        f'<a:graphicData uri="{WPS_NS}">'
        "<wps:wsp>"
        "<wps:cNvSpPr/>"
        "<wps:spPr>"
        '<a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm>'
        "<a:custGeom>"
        "<a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/>"
        "<a:pathLst>"
        '<a:path w="100" h="100">'
        '<a:moveTo><a:pt x="0" y="0"/></a:moveTo>'
        f'<a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>'
        "</a:path>"
        "</a:pathLst>"
        "</a:custGeom>"
        '<a:solidFill><a:srgbClr val="336699"/></a:solidFill>'
        "</wps:spPr>"
        "<wps:bodyPr/>"
        "</wps:wsp>"
        "</a:graphicData>"
        "</a:graphic>"
        "</wp:inline>"
        "</w:drawing>"
    )


def document_xml(choice_radius: str, fallback_radius: str) -> str:
    choice_drawing = _drawing_xml(1, "Custom Geometry 1", choice_radius)
    fallback_drawing = _drawing_xml(2, "Custom Geometry Fallback 1", fallback_radius)
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        f'<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" '
        f'xmlns:wp="{WP_NS}" xmlns:a="{A_NS}" xmlns:wps="{WPS_NS}">'
        "<w:body>"
        "<w:p><w:r><w:t>DML custom-geometry arcTo calibration fixture.</w:t></w:r></w:p>"
        "<w:p><w:r>"
        "<mc:AlternateContent>"
        f'<mc:Choice Requires="wps">{choice_drawing}</mc:Choice>'
        f"<mc:Fallback>{fallback_drawing}</mc:Fallback>"
        "</mc:AlternateContent>"
        "</w:r></w:p>"
        "<w:sectPr>"
        '<w:pgSz w:w="12240" w:h="15840"/>'
        '<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" '
        'w:header="720" w:footer="720" w:gutter="0"/>'
        "</w:sectPr>"
        "</w:body>"
        "</w:document>\n"
    )


def build_package(choice_radius: str, fallback_radius: str) -> bytes:
    parts = [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("word/document.xml", document_xml(choice_radius, fallback_radius)),
        ("word/_rels/document.xml.rels", DOC_RELS),
        ("word/settings.xml", SETTINGS),
        ("word/styles.xml", STYLES),
    ]
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
        for name, text in parts:
            zi = zipfile.ZipInfo(name, date_time=FIXED_ZIP_DT)
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.create_system = 3
            zi.external_attr = 0o644 << 16
            zf.writestr(zi, text.encode("utf-8"))
    return buf.getvalue()


FIXTURES: list[tuple[str, str, str]] = [
    ("27-dml-integer-control.docx", INTEGER_RADIUS, INTEGER_RADIUS),
    ("28-dml-fractional.docx", FRACTIONAL_RADIUS, INTEGER_RADIUS),
    ("29-dml-fallback-fractional.docx", INTEGER_RADIUS, FRACTIONAL_RADIUS),
]


def _branch_radii(
    doc_xml: str,
) -> tuple[tuple[str | None, str | None], tuple[str | None, str | None]]:
    """Return ((mc:Choice wR, hR), (mc:Fallback wR, hR)) from word/document.xml."""
    root = ET.fromstring(doc_xml)
    ac_blocks = root.findall(f".//{{{MC_NS}}}AlternateContent")
    assert len(ac_blocks) == 1, f"expected 1 mc:AlternateContent, found {len(ac_blocks)}"
    children = list(ac_blocks[0])
    assert [c.tag for c in children] == [f"{{{MC_NS}}}Choice", f"{{{MC_NS}}}Fallback"], (
        f"unexpected mc:AlternateContent children: {[c.tag for c in children]}"
    )
    choice, fallback = children
    assert choice.get("Requires") == "wps", f"unexpected mc:Choice Requires={choice.get('Requires')!r}"
    choice_arcs = choice.findall(f".//{{{A_NS}}}arcTo")
    fallback_arcs = fallback.findall(f".//{{{A_NS}}}arcTo")
    all_arcs = root.findall(f".//{{{A_NS}}}arcTo")
    assert len(choice_arcs) == 1 and len(fallback_arcs) == 1 and len(all_arcs) == 2, (
        f"expected 1 a:arcTo per branch (2 total), got choice={len(choice_arcs)} "
        f"fallback={len(fallback_arcs)} total={len(all_arcs)}"
    )
    return (
        (choice_arcs[0].get("wR"), choice_arcs[0].get("hR")),
        (fallback_arcs[0].get("wR"), fallback_arcs[0].get("hR")),
    )


def verify_built(built: dict[str, bytes]) -> None:
    """Assert strict clean-room and one-factor isolation invariants."""
    parts_by_file: dict[str, dict[str, bytes]] = {}
    for fname, raw in built.items():
        with zipfile.ZipFile(io.BytesIO(raw), "r") as zf:
            infos = zf.infolist()
            names = [info.filename for info in infos]
            assert len(names) == len(set(names)), f"{fname}: duplicate ZIP entries"
            part_map: dict[str, bytes] = {}
            for info in infos:
                assert info.create_system == 3, (
                    f"{fname}: {info.filename} create_system={info.create_system} != 3"
                )
                name = info.filename
                data = zf.read(name)
                # Well-formed XML check on every part.
                ET.fromstring(data)
                lower_name = name.lower()
                assert "theme" not in lower_name, f"{fname}: forbidden theme part {name}"
                assert not lower_name.startswith("docprops/"), f"{fname}: unexpected docProps part {name}"
                text = data.decode("utf-8")
                assert "Office Theme" not in text, f"{fname}: Office Theme string in {name}"
                assert "Microsoft Office" not in text, f"{fname}: Microsoft Office string in {name}"
                assert "urn:schemas-microsoft-com:vml" not in text, f"{fname}: VML namespace in {name}"
                assert "schemeClr" not in text, f"{fname}: theme schemeClr reference in {name}"
                assert "gfxdata" not in text, f"{fname}: VML gfxdata blob in {name}"
                part_map[name] = data
            parts_by_file[fname] = part_map

    ctrl = parts_by_file["27-dml-integer-control.docx"]
    for other_name in ("28-dml-fractional.docx", "29-dml-fallback-fractional.docx"):
        other = parts_by_file[other_name]
        assert list(other.keys()) == list(ctrl.keys()), f"{other_name}: part list differs from control"
        for part_name in ctrl:
            if part_name != "word/document.xml":
                assert other[part_name] == ctrl[part_name], (
                    f"{other_name}: non-document part {part_name} differs from control"
                )

    d27 = ctrl["word/document.xml"].decode("utf-8")
    d28 = parts_by_file["28-dml-fractional.docx"]["word/document.xml"].decode("utf-8")
    d29 = parts_by_file["29-dml-fallback-fractional.docx"]["word/document.xml"].decode("utf-8")

    # 27 -> 28 changes only the mc:Choice a:arcTo radii; 27 -> 29 changes only the mc:Fallback ones.
    int_pair = (INTEGER_RADIUS, INTEGER_RADIUS)
    frac_pair = (FRACTIONAL_RADIUS, FRACTIONAL_RADIUS)
    assert _branch_radii(d27) == (int_pair, int_pair), "27: both branches must have integer radii"
    assert _branch_radii(d28) == (frac_pair, int_pair), "28: fractional radii must be in mc:Choice"
    assert _branch_radii(d29) == (int_pair, frac_pair), "29: fractional radii must be in mc:Fallback"

    int_attr = f'wR="{INTEGER_RADIUS}" hR="{INTEGER_RADIUS}"'
    frac_attr = f'wR="{FRACTIONAL_RADIUS}" hR="{FRACTIONAL_RADIUS}"'
    assert d27.count(int_attr) == 2 and d27.count(frac_attr) == 0
    assert d28.count(int_attr) == 1 and d28.count(frac_attr) == 1
    assert d29.count(int_attr) == 1 and d29.count(frac_attr) == 1
    assert d28.replace(frac_attr, int_attr, 1) == d27
    assert d29.replace(frac_attr, int_attr, 1) == d27
    assert d28 != d29


def generate_all() -> dict[str, bytes]:
    built = {
        fname: build_package(choice_r, fallback_r)
        for fname, choice_r, fallback_r in FIXTURES
    }
    verify_built(built)
    return built


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_OUT,
        help="Destination directory for generated .docx files (default: corpus/calibration)",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify files already in --out-dir match freshly generated bytes without writing",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Optional path to write a JSON manifest of sizes and SHA-256 hashes",
    )
    args = parser.parse_args(argv)

    built = generate_all()
    if args.check:
        for fname, expected in built.items():
            target = args.out_dir / fname
            if not target.exists():
                print(f"MISSING: {target}", file=sys.stderr)
                return 1
            actual = target.read_bytes()
            if actual != expected:
                print(
                    f"MISMATCH: {target} "
                    f"(actual {hashlib.sha256(actual).hexdigest()} != "
                    f"expected {hashlib.sha256(expected).hexdigest()})",
                    file=sys.stderr,
                )
                return 1
        print("OK: all three DML calibration fixtures match generator output byte-for-byte")
        return 0

    args.out_dir.mkdir(parents=True, exist_ok=True)
    summary = {}
    for fname, raw in built.items():
        target = args.out_dir / fname
        target.write_bytes(raw)
        digest = hashlib.sha256(raw).hexdigest()
        summary[fname] = {"bytes": len(raw), "sha256": digest}
        print(f"{fname}  {len(raw)}  {digest}")

    if args.manifest is not None:
        args.manifest.parent.mkdir(parents=True, exist_ok=True)
        args.manifest.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
