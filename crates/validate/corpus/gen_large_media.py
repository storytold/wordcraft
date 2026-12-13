#!/usr/bin/env python3
"""Deterministic generator for a ~150 MB media-heavy valid-by-construction .docx.

Used by the #8122 single-file performance benchmark harness to measure wall time,
throughput, and peak RSS on large real-world-shaped media-heavy documents.
The generated .docx is never committed; regenerate locally with this script.

Pure Python 3 stdlib, deterministic (fixed seed, pinned zip timestamps).
"""
import argparse
import os
import random
import struct
import sys
import zipfile
import zlib

XML_DECL = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'

NS_W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
NS_R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
NS_WP = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
NS_A = "http://schemas.openxmlformats.org/drawingml/2006/main"
NS_PIC = "http://schemas.openxmlformats.org/drawingml/2006/picture"
NS_REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
NS_PKG_REL = "http://schemas.openxmlformats.org/package/2006/relationships"
NS_CT = "http://schemas.openxmlformats.org/package/2006/content-types"

PINNED_DATE_TIME = (1980, 1, 1, 0, 0, 0)


def png_chunk(chunk_type: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(chunk_type)
    crc = zlib.crc32(data, crc) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + chunk_type + data + struct.pack(">I", crc)


def make_png(rng: random.Random, target_bytes: int) -> bytes:
    """Build a valid PNG with deterministic incompressible payload (~target_bytes)."""
    sig = b"\x89PNG\r\n\x1a\n"
    # 16x16 RGBA image header; extra bytes go in a valid ancillary chunk so the
    # PNG is well-formed, matches MEDIA-MAGIC, and hits the requested byte size quickly.
    ihdr = png_chunk(b"IHDR", struct.pack(">IIBBBBB", 16, 16, 8, 6, 0, 0, 0))
    raw_scanlines = b"".join(b"\x00" + bytes(16 * 4) for _ in range(16))
    idat = png_chunk(b"IDAT", zlib.compress(raw_scanlines, level=1))
    iend = png_chunk(b"IEND", b"")
    overhead = len(sig) + len(ihdr) + len(idat) + len(iend) + 12
    pad_len = max(0, target_bytes - overhead)
    # Private ancillary chunk (lowercase first byte = ancillary, valid per PNG spec)
    extra = png_chunk(b"prVt", rng.randbytes(pad_len)) if pad_len > 0 else b""
    return sig + ihdr + extra + idat + iend


def make_jpeg(rng: random.Random, target_bytes: int) -> bytes:
    """Build a valid JPEG-headered payload (~target_bytes) matching MEDIA-MAGIC."""
    # SOI + APP0 (JFIF) + repeated APP15 segments + EOI
    soi = b"\xFF\xD8"
    app0_body = b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00"
    app0 = b"\xFF\xE0" + struct.pack(">H", len(app0_body) + 2) + app0_body
    eoi = b"\xFF\xD9"
    remaining = max(0, target_bytes - len(soi) - len(app0) - len(eoi))
    chunks = [soi, app0]
    max_seg = 65531  # max APPn payload (65533 - 2 length bytes)
    while remaining > 0:
        if remaining <= 4:
            break
        seg_payload = min(max_seg, remaining - 4)
        chunks.append(b"\xFF\xEF" + struct.pack(">H", seg_payload + 2) + rng.randbytes(seg_payload))
        remaining -= seg_payload + 4
    chunks.append(eoi)
    return b"".join(chunks)


def make_bmp(rng: random.Random, target_bytes: int) -> bytes:
    """Build a valid uncompressed 24-bit BMP (~target_bytes) matching MEDIA-MAGIC."""
    header_size = 54
    width = 1024
    row_bytes = width * 3  # 3072, already 4-byte aligned
    pixel_target = max(row_bytes, target_bytes - header_size)
    height = max(1, pixel_target // row_bytes)
    pixel_bytes = width * height * 3
    file_size = header_size + pixel_bytes
    file_hdr = struct.pack("<2sIHHI", b"BM", file_size, 0, 0, header_size)
    dib_hdr = struct.pack(
        "<IIIHHIIIIII",
        40,
        width,
        height,
        1,
        24,
        0,
        pixel_bytes,
        2835,
        2835,
        0,
        0,
    )
    return file_hdr + dib_hdr + rng.randbytes(pixel_bytes)


def drawing_xml(docpr_id: int, rid: str, name: str) -> str:
    return (
        f'<w:r><w:drawing>'
        f'<wp:inline distT="0" distB="0" distL="0" distR="0">'
        f'<wp:extent cx="914400" cy="914400"/>'
        f'<wp:docPr id="{docpr_id}" name="{name}"/>'
        f'<wp:cNvGraphicFramePr>'
        f'<a:graphicFrameLocks xmlns:a="{NS_A}" noChangeAspect="1"/>'
        f'</wp:cNvGraphicFramePr>'
        f'<a:graphic xmlns:a="{NS_A}">'
        f'<a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">'
        f'<pic:pic xmlns:pic="{NS_PIC}">'
        f'<pic:nvPicPr>'
        f'<pic:cNvPr id="{docpr_id}" name="{name}"/>'
        f'<pic:cNvPicPr/>'
        f'</pic:nvPicPr>'
        f'<pic:blipFill>'
        f'<a:blip r:embed="{rid}"/>'
        f'<a:stretch><a:fillRect/></a:stretch>'
        f'</pic:blipFill>'
        f'<pic:spPr>'
        f'<a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm>'
        f'<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>'
        f'</pic:spPr>'
        f'</pic:pic>'
        f'</a:graphicData>'
        f'</a:graphic>'
        f'</wp:inline>'
        f'</w:drawing></w:r>'
    )


def make_paused_tiff_74() -> bytes:
    """74-byte classic LE TIFF (D0 -> SubIFD=[D1 malformed, D2 valid]) that pauses in phase 1."""
    d0_off = 8
    d1_off = d0_off + 2 + 2 * 12 + 4  # 38
    d2_off = d1_off + 10              # 48
    sub_arr_off = d2_off + 2 + 12 + 4 # 66
    out = bytearray(b"II*\x00\x08\x00\x00\x00")
    out += struct.pack("<H", 2)
    out += struct.pack("<HHII", 330, 4, 2, sub_arr_off)
    out += struct.pack("<HHII", 40001, 4, 1, 0)
    out += struct.pack("<I", 0)
    assert len(out) == d1_off
    # D1 declares 5 entries but only 10 bytes precede D2 -> pauses with D2 queued.
    out += struct.pack("<H", 5) + bytes(8)
    assert len(out) == d2_off
    # D2 valid 1-entry directory.
    out += struct.pack("<H", 1)
    out += struct.pack("<HHII", 40002, 4, 1, 0)
    out += struct.pack("<I", 0)
    assert len(out) == sub_arr_off
    out += struct.pack("<II", d1_off, d2_off)
    assert len(out) == 74
    return bytes(out)


def write_raw_zip(out_path: str, entries: list) -> None:
    """Write a deterministic raw ZIP archive from (name, method, crc, uncomp_size, payload) tuples."""
    local_chunks = []
    central_chunks = []
    offset = 0
    for name, method, crc, uncomp_size, payload in entries:
        name_bytes = name.encode("utf-8")
        comp_size = len(payload)
        local_hdr = struct.pack(
            "<IHHHHHIIIHH",
            0x04034B50,
            20,
            0,
            method,
            0,
            0x0021,  # 1980-01-01
            crc & 0xFFFFFFFF,
            comp_size,
            uncomp_size & 0xFFFFFFFF,
            len(name_bytes),
            0,
        )
        local_chunks.append(local_hdr)
        local_chunks.append(name_bytes)
        local_chunks.append(payload)
        central_hdr = struct.pack(
            "<IHHHHHHIIIHHHHHII",
            0x02014B50,
            20,
            20,
            0,
            method,
            0,
            0x0021,
            crc & 0xFFFFFFFF,
            comp_size,
            uncomp_size & 0xFFFFFFFF,
            len(name_bytes),
            0,
            0,
            0,
            0,
            0,
            offset,
        )
        central_chunks.append(central_hdr)
        central_chunks.append(name_bytes)
        offset += len(local_hdr) + len(name_bytes) + comp_size

    cd_bytes = b"".join(central_chunks)
    eocd = struct.pack(
        "<IHHHHIIH",
        0x06054B50,
        0,
        0,
        len(entries),
        len(entries),
        len(cd_bytes),
        offset,
        0,
    )
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "wb") as f:
        for chunk in local_chunks:
            f.write(chunk)
        f.write(cd_bytes)
        f.write(eocd)


def deflate_zeros_stream(output_bytes: int, bad_final_block: bool, level: int = 1) -> tuple:
    """Raw DEFLATE of b'\\x89PNG' + zeros totaling output_bytes; returns (compressed, crc32)."""
    assert output_bytes >= 4
    prefix = b"\x89PNG"
    comp = zlib.compressobj(level=level, method=zlib.DEFLATED, wbits=-15)
    crc = zlib.crc32(prefix)
    chunks = [comp.compress(prefix)]
    rem = output_bytes - len(prefix)
    block = bytes(1024 * 1024)
    while rem > 0:
        n = min(len(block), rem)
        piece = block if n == len(block) else block[:n]
        crc = zlib.crc32(piece, crc)
        chunks.append(comp.compress(piece))
        rem -= n
    if bad_final_block:
        chunks.append(comp.flush(zlib.Z_SYNC_FLUSH))
        chunks.append(b"\x07")
    else:
        chunks.append(comp.flush(zlib.Z_FINISH))
    return b"".join(chunks), crc & 0xFFFFFFFF


def generate_corrupt_binary_docx(
    out_path: str,
    output_bytes: int,
    variant: str,
    parts_count: int = 1,
    compress_level: int = 1,
) -> dict:
    """Build a minimal valid .docx with one or more large compressed PNGs (valid, bad-CRC, or bad-final-block)."""
    assert parts_count >= 1
    content_types = (
        XML_DECL
        + f'<Types xmlns="{NS_CT}">'
        + '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        + '<Default Extension="xml" ContentType="application/xml"/>'
        + '<Default Extension="png" ContentType="image/png"/>'
        + '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
        + '</Types>'
    ).encode("utf-8")
    pkg_rels = (
        XML_DECL
        + f'<Relationships xmlns="{NS_PKG_REL}">'
        + f'<Relationship Id="rId1" Type="{NS_REL}/officeDocument" Target="word/document.xml"/>'
        + '</Relationships>'
    ).encode("utf-8")
    doc_rels = (
        XML_DECL
        + f'<Relationships xmlns="{NS_PKG_REL}">'
        + f'<Relationship Id="rId1" Type="{NS_REL}/image" Target="media/bullet.png"/>'
        + '</Relationships>'
    ).encode("utf-8")
    doc_xml = (
        XML_DECL
        + f'<w:document xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:wp="{NS_WP}">'
        + '<w:body><w:p>'
        + drawing_xml(1, "rId1", "bullet.png")
        + '</w:p></w:body></w:document>'
    ).encode("utf-8")

    bad_final = variant in ("corrupt-final-block", "corrupt-final-block-multi")
    base_part = output_bytes // parts_count
    rem_bytes = output_bytes - base_part * parts_count
    part_sizes = [base_part] * parts_count
    part_sizes[-1] += rem_bytes
    stream_cache = {}

    entries = []
    total_uncompressed = 0
    for name, data in (
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", pkg_rels),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/document.xml", doc_xml),
    ):
        entries.append((name, 0, zlib.crc32(data) & 0xFFFFFFFF, len(data), data))
        total_uncompressed += len(data)
    for idx, part_bytes in enumerate(part_sizes):
        if part_bytes not in stream_cache:
            compressed, crc = deflate_zeros_stream(part_bytes, bad_final_block=bad_final, level=compress_level)
            if variant == "corrupt-crc":
                crc ^= 1
            stream_cache[part_bytes] = (compressed, crc)
        compressed, crc = stream_cache[part_bytes]
        name = "word/media/bullet.png" if idx == 0 else f"word/media/p{idx}.png"
        entries.append((name, 8, crc, part_bytes, compressed))
        total_uncompressed += part_bytes
    write_raw_zip(out_path, entries)
    file_size = os.path.getsize(out_path)
    return {
        "path": out_path,
        "file_bytes": file_size,
        "uncompressed_bytes": total_uncompressed,
        "media_parts": parts_count,
        "stored_entries": 4,
        "deflated_entries": parts_count,
        "seed": 8122,
        "variant": variant,
        "compress_level": compress_level,
    }


def write_zip_entry(zf: zipfile.ZipFile, name: str, data: bytes, compress_type: int) -> None:
    zi = zipfile.ZipInfo(filename=name, date_time=PINNED_DATE_TIME)
    zi.compress_type = compress_type
    zi.external_attr = 0o644 << 16
    zf.writestr(zi, data, compress_type=compress_type, compresslevel=1 if compress_type == zipfile.ZIP_DEFLATED else None)


def generate_large_media(
    out_path: str,
    target_mb: float,
    parts_count: int,
    seed: int,
    mismatch_magic: bool = False,
    variant: str = "valid",
    pairs: int = 15,
    compress_level: int = None,
) -> dict:
    if mismatch_magic and variant == "valid":
        variant = "mismatch-magic"
    if variant in ("corrupt-crc", "corrupt-final-block", "valid-zeros"):
        level = 1 if compress_level is None else compress_level
        return generate_corrupt_binary_docx(
            out_path,
            int(round(target_mb * 1_000_000)),
            variant,
            parts_count=1,
            compress_level=level,
        )
    if variant == "corrupt-final-block-multi":
        level = 9 if compress_level is None else compress_level
        return generate_corrupt_binary_docx(
            out_path,
            int(round(target_mb * 1_000_000)),
            variant,
            parts_count=parts_count,
            compress_level=level,
        )

    rng = random.Random(seed)
    target_bytes = int(target_mb * 1_000_000)
    per_part = max(4096, target_bytes // parts_count)

    # Plan media entries: mix of PNG, JPEG, BMP and STORED vs DEFLATED.
    media_specs = []
    for idx in range(1, parts_count + 1):
        mod = idx % 10
        if mod in (1, 2, 3, 4, 5):
            ext = "png"
            ct = "image/png"
        elif mod in (6, 7, 8, 9):
            ext = "jpeg"
            ct = "image/jpeg"
        else:
            ext = "bmp"
            ct = "image/bmp"
        # Mix STORED (2/3) and DEFLATED (1/3) so both zip paths are exercised at scale.
        compress = zipfile.ZIP_DEFLATED if (idx % 3 == 0) else zipfile.ZIP_STORED
        name = f"word/media/image{idx:03d}.{ext}"
        rid = f"rId{idx + 10}"
        media_specs.append((idx, name, ext, ct, rid, compress))

    content_types = (
        XML_DECL
        + f'<Types xmlns="{NS_CT}">'
        + '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        + '<Default Extension="xml" ContentType="application/xml"/>'
        + '<Default Extension="png" ContentType="image/png"/>'
        + '<Default Extension="jpeg" ContentType="image/jpeg"/>'
        + '<Default Extension="bmp" ContentType="image/bmp"/>'
        + '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
        + '<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>'
        + '<Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>'
        + '<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>'
        + '<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>'
        + '</Types>'
    ).encode("utf-8")

    pkg_rels = (
        XML_DECL
        + f'<Relationships xmlns="{NS_PKG_REL}">'
        + f'<Relationship Id="rId1" Type="{NS_REL}/officeDocument" Target="word/document.xml"/>'
        + '</Relationships>'
    ).encode("utf-8")

    doc_rel_items = [
        f'<Relationship Id="rId1" Type="{NS_REL}/styles" Target="styles.xml"/>',
        f'<Relationship Id="rId2" Type="{NS_REL}/settings" Target="settings.xml"/>',
        f'<Relationship Id="rId3" Type="{NS_REL}/header" Target="header1.xml"/>',
        f'<Relationship Id="rId4" Type="{NS_REL}/footer" Target="footer1.xml"/>',
    ]
    for _, name, _, _, rid, _ in media_specs:
        rel_target = name[len("word/"):]
        doc_rel_items.append(
            f'<Relationship Id="{rid}" Type="{NS_REL}/image" Target="{rel_target}"/>'
        )
    doc_rels = (
        XML_DECL
        + f'<Relationships xmlns="{NS_PKG_REL}">'
        + "".join(doc_rel_items)
        + '</Relationships>'
    ).encode("utf-8")

    styles_xml = (
        XML_DECL
        + f'<w:styles xmlns:w="{NS_W}">'
        + '<w:style w:type="paragraph" w:default="1" w:styleId="Normal">'
        + '<w:name w:val="Normal"/>'
        + '</w:style>'
        + '<w:style w:type="paragraph" w:styleId="Heading1">'
        + '<w:name w:val="heading 1"/><w:basedOn w:val="Normal"/>'
        + '</w:style>'
        + '</w:styles>'
    ).encode("utf-8")

    settings_xml = (
        XML_DECL
        + f'<w:settings xmlns:w="{NS_W}">'
        + '<w:defaultTabStop w:val="720"/>'
        + '</w:settings>'
    ).encode("utf-8")

    header_xml = (
        XML_DECL
        + f'<w:hdr xmlns:w="{NS_W}">'
        + '<w:p><w:r><w:t>Large Media Benchmark Header</w:t></w:r></w:p>'
        + '</w:hdr>'
    ).encode("utf-8")

    footer_xml = (
        XML_DECL
        + f'<w:ftr xmlns:w="{NS_W}">'
        + '<w:p><w:r><w:t>Large Media Benchmark Footer</w:t></w:r></w:p>'
        + '</w:ftr>'
    ).encode("utf-8")

    # Realistic XML body referencing every media part + narrative paragraphs.
    body_parts = [
        '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>'
        '<w:r><w:t>Media-Heavy Document Benchmark</w:t></w:r></w:p>'
    ]
    bm_id = 1
    for idx, name, ext, _, rid, _ in media_specs:
        short = os.path.basename(name)
        body_parts.append(
            f'<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>'
            f'<w:bookmarkStart w:id="{bm_id}" w:name="sec_{idx:03d}"/>'
            f'<w:r><w:t>Section {idx}: Embedded {ext.upper()} asset ({short})</w:t></w:r>'
            f'<w:bookmarkEnd w:id="{bm_id}"/></w:p>'
        )
        bm_id += 1
        for p in range(1, 9):
            body_parts.append(
                f'<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr>'
                f'<w:r><w:t>Paragraph {p} describing figure {idx} ({short}) with realistic '
                f'document structure, styles, bookmarks, and cross-referenced drawing elements.</w:t></w:r></w:p>'
            )
        body_parts.append(f'<w:p>{drawing_xml(idx, rid, short)}</w:p>')

    body_parts.append(
        '<w:sectPr>'
        '<w:headerReference w:type="default" r:id="rId3"/>'
        '<w:footerReference w:type="default" r:id="rId4"/>'
        '<w:pgSz w:w="12240" w:h="15840"/>'
        '<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>'
        '</w:sectPr>'
    )
    document_xml = (
        XML_DECL
        + f'<w:document xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:wp="{NS_WP}">'
        + '<w:body>'
        + "".join(body_parts)
        + '</w:body></w:document>'
    ).encode("utf-8")

    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    stored_count = 0
    deflated_count = 0
    total_uncompressed = 0
    with zipfile.ZipFile(out_path, "w") as zf:
        for name, data in (
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", pkg_rels),
            ("word/_rels/document.xml.rels", doc_rels),
            ("word/styles.xml", styles_xml),
            ("word/settings.xml", settings_xml),
            ("word/header1.xml", header_xml),
            ("word/footer1.xml", footer_xml),
            ("word/document.xml", document_xml),
        ):
            write_zip_entry(zf, name, data, zipfile.ZIP_DEFLATED)
            total_uncompressed += len(data)
            deflated_count += 1

        tiff_74 = make_paused_tiff_74() if variant in ("mismatch-tiff-alternating", "mismatch-tiff-last") else None
        big_mismatch = (b"????" + bytes(10_000_000 - 4)) if tiff_74 is not None else None
        if variant in ("mismatch-tiff-alternating", "mismatch-tiff-last"):
            planned = []
            for slot_idx, (_, name, _, _, _, _) in enumerate(media_specs):
                if slot_idx < pairs * 2:
                    is_tiff = (slot_idx % 2 == 1)
                    payload = tiff_74 if is_tiff else big_mismatch
                else:
                    is_tiff = False
                    payload = b"????"
                planned.append((is_tiff, name, payload))
            if variant == "mismatch-tiff-last":
                planned = [item for item in planned if not item[0]] + [item for item in planned if item[0]]
            for _, name, payload in planned:
                write_zip_entry(zf, name, payload, zipfile.ZIP_STORED)
                total_uncompressed += len(payload)
                stored_count += 1
        else:
            for _, name, ext, _, _, compress in media_specs:
                if ext == "png":
                    payload = make_png(rng, per_part)
                elif ext == "jpeg":
                    payload = make_jpeg(rng, per_part)
                else:
                    payload = make_bmp(rng, per_part)
                if variant == "mismatch-magic" and len(payload) >= 4:
                    payload = b"????" + payload[4:]
                write_zip_entry(zf, name, payload, compress)
                total_uncompressed += len(payload)
                if compress == zipfile.ZIP_STORED:
                    stored_count += 1
                else:
                    deflated_count += 1

    file_size = os.path.getsize(out_path)
    return {
        "path": out_path,
        "file_bytes": file_size,
        "uncompressed_bytes": total_uncompressed,
        "media_parts": parts_count,
        "stored_entries": stored_count,
        "deflated_entries": deflated_count,
        "seed": seed,
        "mismatch_magic": variant == "mismatch-magic",
        "variant": variant,
        "pairs": pairs,
    }


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("-o", "--out", required=True, help="output .docx path")
    ap.add_argument("--target-mb", type=float, default=150.0, help="target file size in MB (default: 150)")
    ap.add_argument("--parts", type=int, default=30, help="number of media parts (default: 30)")
    ap.add_argument("--seed", type=int, default=8122, help="deterministic RNG seed (default: 8122)")
    ap.add_argument(
        "--mismatch-magic",
        action="store_true",
        help="replace the first 4 bytes of every media payload with '????' (valid CRCs) to benchmark mismatched-media streaming",
    )
    ap.add_argument(
        "--variant",
        choices=(
            "valid",
            "mismatch-magic",
            "mismatch-tiff-alternating",
            "mismatch-tiff-last",
            "corrupt-crc",
            "corrupt-final-block",
            "corrupt-final-block-multi",
            "valid-zeros",
        ),
        default="valid",
        help="corpus variant to generate (default: valid)",
    )
    ap.add_argument(
        "--pairs",
        type=int,
        default=15,
        help="number of (10 MB mismatch, 74 B paused TIFF) pairs for mismatch-tiff-* variants (default: 15)",
    )
    ap.add_argument(
        "--compress-level",
        type=int,
        default=None,
        help="DEFLATE compression level (0-9) for corrupt-* / valid-zeros variants (default: 1 single, 9 multi)",
    )
    args = ap.parse_args(argv)
    info = generate_large_media(
        args.out,
        args.target_mb,
        args.parts,
        args.seed,
        mismatch_magic=args.mismatch_magic,
        variant=args.variant,
        pairs=args.pairs,
        compress_level=args.compress_level,
    )
    print(
        f"OK large-media: path={info['path']} size={info['file_bytes']} "
        f"({info['file_bytes'] / 1e6:.2f} MB) uncompressed={info['uncompressed_bytes']} "
        f"media_parts={info['media_parts']} stored={info['stored_entries']} "
        f"deflated={info['deflated_entries']} seed={info['seed']} variant={info['variant']}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
