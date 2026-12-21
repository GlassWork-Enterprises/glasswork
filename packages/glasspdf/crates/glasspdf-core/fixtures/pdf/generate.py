#!/usr/bin/env python3
"""Original, deterministic Apache-2.0 PDF probes; Python standard library only.

These deliberately do not claim native-viewer or real-world writer coverage.
Run from any directory. Only generated/ is written, here (the GlassPDF SDK's
corpus) and, inside a GlassWork checkout, in the host copy
apps/desktop/src-tauri/fixtures/pdf/generated/, which GlassWork's contract
lock `independent_pdf_corpus_matches_host_corpus` holds byte for byte to this
one. Donated files are untouched.

The encrypted probes hand-roll PDF V=1 / R=2 (RC4, 40-bit) and V=2 / R=3
(RC4, 128-bit) encryption from PDF 32000-1:2008: Algorithm 2 (encryption key),
Algorithm 3 (O value), Algorithm 4 (U value, revision 2), Algorithm 5 (U
value, revision 3) and Algorithm 1 (per-object keys), plus RC4.
Passwords are fixture constants recorded in README.md; they protect nothing
and exist so the encrypted-open path and the permissions flags have something
deterministic to exercise.
"""
from pathlib import Path
import hashlib
import json
import re
import zlib

OUT = Path(__file__).resolve().parent / "generated"
# packages/glasspdf/crates/glasspdf-core/fixtures/pdf -> the repository root.
HOST_OUT = Path(__file__).resolve().parents[6] / "apps/desktop/src-tauri/fixtures/pdf/generated"


def stream(data, attributes=b""):
    return b"<< /Length " + str(len(data)).encode() + b" " + attributes + b" >>\nstream\n" + data + b"\nendstream"


def pdf(objects, trailer_extra=b"", enc=None):
    """Assemble objects into a PDF.

    trailer_extra is appended inside the trailer dict (e.g. /Encrypt /ID).
    enc is (file_key, encrypt_dict_objnum_1based) or None; when set, every
    object except the encryption dictionary has its literal strings and
    stream payloads RC4-encrypted with per-object keys.
    """
    result = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for index, value in enumerate(objects, 1):
        if enc is not None and index != enc[1]:
            value = encrypt_body(value, index, enc[0])
        offsets.append(len(result))
        result += f"{index} 0 obj\n".encode() + value + b"\nendobj\n"
    xref = len(result)
    result += f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode()
    result += b"".join(f"{offset:010d} 00000 n \n".encode() for offset in offsets[1:])
    result += f"trailer\n<< /Size {len(offsets)} /Root 1 0 R".encode() + trailer_extra + b" >>\nstartxref\n" + str(xref).encode() + b"\n%%EOF\n"
    return bytes(result)


# ---------------------------------------------------------------------------
# V=1 / R=2 (RC4, 40-bit) and V=2 / R=3 (RC4, 128-bit) encryption, per the
# PDF reference. R=3 adds the 50 MD5 rounds and 19 extra RC4 passes, and reads
# permission bits 9-12 (form fill, accessibility extract, assemble,
# high-quality print) that R=2 ignores.
# ---------------------------------------------------------------------------

# The 32-byte padding string used by the password algorithms.
PASSWORD_PADDING = bytes([
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56,
    0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80,
    0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
])

# Key length in bytes per security handler revision.
KEY_LEN = {2: 5, 3: 16}


def rc4(key, data):
    state = list(range(256))
    j = 0
    for i in range(256):
        j = (j + state[i] + key[i % len(key)]) % 256
        state[i], state[j] = state[j], state[i]
    i = j = 0
    out = bytearray()
    for byte in data:
        i = (i + 1) % 256
        j = (j + state[i]) % 256
        state[i], state[j] = state[j], state[i]
        out.append(byte ^ state[(state[i] + state[j]) % 256])
    return bytes(out)


def pad_password(password):
    return (password + PASSWORD_PADDING)[:32]


def object_key(file_key, objnum, gennum=0):
    """Per-object RC4 key (Algorithm 1): MD5(file key + objnum + gennum)."""
    digest = hashlib.md5(
        file_key + objnum.to_bytes(3, "little") + gennum.to_bytes(2, "little")
    ).digest()
    return digest[: min(len(file_key) + 5, 16)]


def rc4_rounds(key, data):
    """R=3's RC4 chain: one pass with key, then 19 with each byte XOR i."""
    data = rc4(key, data)
    for i in range(1, 20):
        data = rc4(bytes(byte ^ i for byte in key), data)
    return data


def compute_owner_entry(owner_password, user_password, revision):
    """Owner password value (Algorithm 3): RC4(padded user, MD5(padded owner))."""
    digest = hashlib.md5(pad_password(owner_password)).digest()
    if revision >= 3:
        for _ in range(50):
            digest = hashlib.md5(digest).digest()
    key = digest[: KEY_LEN[revision]]
    if revision >= 3:
        return rc4_rounds(key, pad_password(user_password))
    return rc4(key, pad_password(user_password))


def compute_file_key(user_password, owner_entry, permissions, id_first, revision):
    """Encryption dictionary's file key (Algorithm 2)."""
    length = KEY_LEN[revision]
    digest = hashlib.md5()
    digest.update(pad_password(user_password))
    digest.update(owner_entry)
    digest.update(permissions.to_bytes(4, "little", signed=True))
    digest.update(bytes.fromhex(id_first))
    key = digest.digest()
    if revision >= 3:
        for _ in range(50):
            key = hashlib.md5(key[:length]).digest()
    return key[:length]


def compute_user_entry(file_key, id_first, revision):
    """User password value: Algorithm 4 (R=2) RC4(file key, padding string);
    Algorithm 5 (R=3) the RC4 chain over MD5(padding + first ID), then 16
    arbitrary bytes (zeros here) that readers do not compare."""
    if revision >= 3:
        digest = hashlib.md5(PASSWORD_PADDING + bytes.fromhex(id_first)).digest()
        return rc4_rounds(file_key, digest) + bytes(16)
    return rc4(file_key, PASSWORD_PADDING)


def verify_user_password(candidate, owner_entry, permissions, id_first, user_entry, revision):
    """Authenticate a candidate user password (Algorithm 6 style)."""
    key = compute_file_key(candidate, owner_entry, permissions, id_first, revision)
    compared = 16 if revision >= 3 else 32
    return compute_user_entry(key, id_first, revision)[:compared] == user_entry[:compared]


def unescape_pdf_string(raw):
    out = bytearray()
    i = 0
    while i < len(raw):
        if raw[i : i + 1] == b"\\" and i + 1 < len(raw):
            nxt = raw[i + 1 : i + 2]
            simple = {b"n": b"\n", b"r": b"\r", b"t": b"\t", b"b": b"\b", b"f": b"\f"}
            if nxt in simple:
                out += simple[nxt]
                i += 2
            elif nxt in b"\\()":
                out += nxt
                i += 2
            elif nxt in b"01234567":
                j = i + 1
                digits = b""
                while j < len(raw) and len(digits) < 3 and raw[j : j + 1] in b"01234567":
                    digits += raw[j : j + 1]
                    j += 1
                out.append(int(digits, 8) & 0xFF)
                i = j
            elif nxt == b"\n":
                i += 2
            elif nxt == b"\r":
                i += 3 if raw[i + 2 : i + 3] == b"\n" else 2
            else:
                out += nxt
                i += 2
        else:
            out += raw[i : i + 1]
            i += 1
    return bytes(out)


def encrypt_literal_strings(data, okey):
    """Replace each balanced (...) literal with a <hex> of its RC4 bytes."""
    out = bytearray()
    i, n = 0, len(data)
    while i < n:
        if data[i : i + 1] != b"(":
            out += data[i : i + 1]
            i += 1
            continue
        depth = 1
        j = i + 1
        raw = bytearray()
        while j < n and depth > 0:
            byte = data[j : j + 1]
            if byte == b"\\" and j + 1 < n:
                raw += data[j : j + 2]
                j += 2
                continue
            if byte == b"(":
                depth += 1
            elif byte == b")":
                depth -= 1
                if depth == 0:
                    break
            raw += byte
            j += 1
        assert depth == 0, "unbalanced literal string in fixture object"
        out += b"<" + rc4(okey, unescape_pdf_string(bytes(raw))).hex().encode() + b">"
        i = j + 1
    return bytes(out)


def encrypt_body(body, objnum, file_key):
    """RC4-encrypt a body object's literal strings and stream payloads."""
    okey = object_key(file_key, objnum)
    parts = []
    pos = 0
    while True:
        start = body.find(b"stream\n", pos)
        if start == -1:
            parts.append(encrypt_literal_strings(body[pos:], okey))
            break
        end = body.find(b"\nendstream", start)
        assert end != -1, "stream without endstream in fixture object"
        parts.append(encrypt_literal_strings(body[pos : start + len(b"stream\n")], okey))
        parts.append(rc4(okey, body[start + len(b"stream\n") : end]))
        pos = end
    return b"".join(parts)


def encrypted_pdf(user_password, owner_password, permissions, text, id_seed, revision=2, field=None):
    """One-page encrypted document with /Encrypt, /ID and xref: V=1/R=2
    (RC4, 40-bit) or V=2/R=3 (RC4, 128-bit). field, when given, adds form()'s
    text field Name holding that value, its strings and appearance stream
    encrypted like the rest."""
    id_first = hashlib.md5(b"glasspdf-" + id_seed + b"-id-1").hexdigest()
    id_second = hashlib.md5(b"glasspdf-" + id_seed + b"-id-2").hexdigest()
    owner_entry = compute_owner_entry(owner_password, user_password, revision)
    file_key = compute_file_key(user_password, owner_entry, permissions, id_first, revision)
    user_entry = compute_user_entry(file_key, id_first, revision)
    # Pin the implementation against itself: the right password must verify,
    # a wrong one must not. Independent certification happens in a real
    # reader; see README.md.
    check = (owner_entry, permissions, id_first, user_entry, revision)
    assert verify_user_password(user_password, *check)
    assert not verify_user_password(b"wrong-password", *check)
    version = {2: 1, 3: 2}[revision]
    key_bits = KEY_LEN[revision] * 8
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream(b"BT /F1 14 Tf 30 340 Td (" + text + b") Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ]
    if field is not None:
        objects[0] = b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] /NeedAppearances true /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
        objects[2] = objects[2].replace(b"/Contents 4 0 R", b"/Contents 4 0 R /Annots [6 0 R]")
        objects += [
            b"<< /Type /Annot /Subtype /Widget /Rect [30 280 270 310] /P 3 0 R /F 4 /FT /Tx /T (Name) /V ("
            + field + b") /DA (/Helv 12 Tf 0 g) /AP << /N 7 0 R >> >>",
            stream(b"1 1 1 rg 0 0 240 30 re f 0 0 0 RG 0 0 240 30 re S", b"/Type /XObject /Subtype /Form /BBox [0 0 240 30]"),
        ]
    objects += [
        f"<< /Filter /Standard /V {version} /R {revision} /Length {key_bits} /O <".encode()
        + owner_entry.hex().encode()
        + b"> /U <" + user_entry.hex().encode() + b"> /P " + str(permissions).encode() + b" >>",
    ]
    encrypt_ref = len(objects)
    trailer_extra = (
        b" /Encrypt " + str(encrypt_ref).encode() + b" 0 R"
        b" /ID [<" + id_first.encode() + b"> <" + id_second.encode() + b">]"
    )
    data = pdf(objects, trailer_extra=trailer_extra, enc=(file_key, encrypt_ref))
    assert text not in data, "probe text must not leak in plaintext"
    assert field is None or field not in data, "field value must not leak in plaintext"
    return data


def encrypted_user():
    return encrypted_pdf(
        user_password=b"glasspdf",
        owner_password=b"glass-owner-probe",
        permissions=-4,  # all R=2 operations allowed
        text=b"GlassPDF encrypted user probe",
        id_seed=b"encrypted-user",
    )


def encrypted_owner_only():
    return encrypted_pdf(
        user_password=b"",
        owner_password=b"ownerpass",
        permissions=-8,  # -4 with the print bit cleared: printing denied
        text=b"GlassPDF owner-only probe",
        id_seed=b"encrypted-owner-only",
    )


def encrypted_no_changes():
    return encrypted_pdf(
        user_password=b"",
        owner_password=b"ownerpass",
        # -4 with bit 4 (modify, and assemble at R=2) and bit 6 (annotate and
        # fill forms) cleared: print and copy allowed, every write denied.
        permissions=-44,
        text=b"GlassPDF no-changes probe",
        id_seed=b"encrypted-no-changes",
    )


# R=3 permission probes. P is 32 bits: bits 1-2 clear, bits 7-8 and 13-32
# set (0xFFFFF0C0), plus exactly one permission bit each, so print, copy and
# every other write are denied.
R3_RESERVED = 0xFFFFF0C0


def r3_single_permission(bit, text, id_seed, field=None):
    permissions = R3_RESERVED | (1 << (bit - 1))
    return encrypted_pdf(
        user_password=b"",
        owner_password=b"ownerpass",
        permissions=permissions - (1 << 32),
        text=text,
        id_seed=id_seed,
        revision=3,
        field=field,
    )


def encrypted_r3_fill_only():
    # Bit 9: fill existing form fields, without bit 6 (annotate).
    return r3_single_permission(9, b"GlassPDF R3 fill-only probe", b"encrypted-r3-fill-only")


def encrypted_r3_form():
    # Bit 9 alone, as encrypted-r3-fill-only.pdf, with a text field to fill.
    return r3_single_permission(
        9, b"GlassPDF R3 form probe", b"encrypted-r3-form", field=b"Encrypted Person"
    )


def encrypted_r3_annotate_only():
    # Bit 6: annotate, which at R=3 also grants form filling, without bit 9.
    return r3_single_permission(6, b"GlassPDF R3 annotate-only probe", b"encrypted-r3-annotate-only")


def encrypted_r3_assemble_only():
    # Bit 11: assemble (insert, rotate, delete pages), without bit 4 (modify).
    return r3_single_permission(11, b"GlassPDF R3 assemble-only probe", b"encrypted-r3-assemble-only")


def font_no_tounicode():
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream(b"BT /F1 24 Tf 30 340 Td (No ToUnicode probe) Tj ET"),
        # WinAnsi-encoded Base14 font with deliberately no ToUnicode CMap:
        # text extraction must fall back to the declared encoding.
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ])


def font_type3():
    a_glyph = stream(
        b"500 0 0 0 500 700 d1\n0 0 m 500 0 l 250 700 l h S",
        b"/Type /XObject",
    )
    b_glyph = stream(
        b"500 0 0 0 500 700 d1\n0 0 m 500 0 l 500 700 l 0 700 l h f",
        b"/Type /XObject",
    )
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>",
        b"<< /Type /Font /Subtype /Type3 /Name /F1 /FontBBox [0 0 500 700] "
        b"/FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /A 5 0 R /B 6 0 R >> "
        b"/Encoding << /Type /Encoding /Differences [65 /A 66 /B] >> "
        b"/FirstChar 65 /LastChar 66 /Widths [500 500] /Resources << >> >>",
        a_glyph,
        b_glyph,
        stream(b"BT /F1 48 Tf 30 300 Td (ABAB) Tj ET"),
    ])


def image_only():
    # 2x2 RGB, no text operators anywhere on the page.
    pixels = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255])
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>",
        stream(b"q 100 0 0 100 0 0 cm /Im1 Do Q"),
        stream(zlib.compress(pixels), b"/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode"),
    ])


def malformed_bad_xref():
    # Valid objects; every in-use xref offset zeroed so readers must recover
    # the table by scanning (or fail, if they are strict).
    data = linked_annotated()
    corrupted, count = re.subn(rb"\d{10} 00000 n ", b"0000000000 00000 n ", data)
    assert count == 10, f"expected 10 xref entries, rewrote {count}"
    return corrupted


def malformed_truncated():
    # A valid document cut at two-thirds: mid-object, no %%EOF.
    data = long_document()
    return data[: len(data) * 2 // 3]


def linked_annotated():
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /r >> 1 << /S /D /St 7 >>] >> >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R /Annots [8 0 R 9 0 R 10 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate 90 /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        stream(b"BT /F1 14 Tf 30 340 Td (GlassPDF linked fixture) Tj 0 -30 Td (Jump to page two) Tj ET"),
        stream(b"BT /F1 14 Tf 30 340 Td (Second page needle) Tj ET"),
        b"<< /Type /Annot /Subtype /Link /Rect [30 335 190 355] /A << /S /URI /URI (https://example.com/glasspdf) >> >>",
        b"<< /Type /Annot /Subtype /Link /Rect [30 305 190 325] /Dest [4 0 R /Fit] >>",
        b"<< /Type /Annot /Subtype /Text /Rect [230 330 250 350] /NM (fixture-note) /Contents (Retained review note) /T (GlassWork fixture) /F 4 >>",
    ])


def form(signature=False, signed=False, unsigned_first=False):
    field = b"/FT /Sig /T (Signature)" if signature else b"/FT /Tx /T (Name) /V (Fixture Person) /DA (/Helv 12 Tf 0 g)"
    if signed:
        field += b" /V 8 0 R"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] /NeedAppearances true /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R /Annots [6 0 R] >>",
        stream(b"BT /F1 14 Tf 30 340 Td (Form fixture) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Annot /Subtype /Widget /Rect [30 280 270 310] /P 3 0 R /F 4 " + field + b" /AP << /N 7 0 R >> >>",
        stream(b"1 1 1 rg 0 0 240 30 re f 0 0 0 RG 0 0 240 30 re S", b"/Type /XObject /Subtype /Form /BBox [0 0 240 30]"),
    ]
    if signed:
        # Presence probe only: no private key, certificate, or valid CMS signature.
        objects.append(b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 100 200 100] /Contents <01020304> /Reason (Synthetic signature-presence probe) >>")
    if unsigned_first:
        objects[0] = objects[0].replace(b"/Fields [6 0 R]", b"/Fields [9 0 R 6 0 R]")
        objects[2] = objects[2].replace(b"/Annots [6 0 R]", b"/Annots [9 0 R 6 0 R]")
        objects.append(b"<< /Type /Annot /Subtype /Widget /FT /Sig /T (Empty first) /Rect [30 240 270 270] /P 3 0 R /F 4 >>")
    return pdf(objects)


def scan():
    # Four opaque RGB quadrants, exact and independent of installed fonts.
    pixels = bytes(component for y in range(40) for x in range(30)
                   for component in ((255, 0, 0) if x < 15 and y < 20 else
                                     (0, 255, 0) if y < 20 else
                                     (0, 0, 255) if x < 15 else (255, 255, 0)))
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>",
        stream(b"q 300 0 0 400 0 0 cm /Im1 Do Q"),
        stream(zlib.compress(pixels), b"/Type /XObject /Subtype /Image /Width 30 /Height 40 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode"),
    ])


def long_document():
    objects = [b"<< /Type /Catalog /Pages 2 0 R >>", b"", b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    kids = []
    for page in range(1, 121):
        index = len(objects) + 1
        kids.append(f"{index} 0 R")
        objects += [f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 3 0 R >> >> /Contents {index + 1} 0 R >>".encode(),
                    stream(f"BT /F1 14 Tf 30 340 Td (Long fixture page {page:03d} needle) Tj ET".encode())]
    objects[1] = f"<< /Type /Pages /Kids [{' '.join(kids)}] /Count 120 >>".encode()
    return pdf(objects)


def overlapping_text():
    # Alternating Base14 faces force distinct PDFium segment rectangles.
    # Tight positioning makes those rectangles overlap without repeating any
    # source character. Region-based reads therefore duplicate neighbors.
    content = []
    for y, label, value in [(160, "YoY", "37.5%"), (130, "YoY", "-0.1%")]:
        for start, word in [(30, label), (170, value)]:
            x = start
            for index, char in enumerate(word):
                face = "F1" if index % 2 == 0 else "F2"
                content.append(f"BT /{face} 12 Tf 1 0 0 1 {x:g} {y} Tm ({char}) Tj ET")
                x += 3 if char in ".-" else 6
    content.append("BT /F1 12 Tf 30 95 Td (repeat repeat) Tj ET")
    content.append("BT /F1 12 Tf 0 1 -1 0 260 30 Tm (Turn) Tj ET")
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] "
        b"/Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique /Encoding /WinAnsiEncoding >>",
        stream("\n".join(content).encode()),
    ])


def outline_metadata():
    # Three pages, a nested outline and a full /Info dictionary. Chapter 1
    # targets page 1 by /Dest, its child page 2; Chapter 2 targets page 3
    # through a GoTo action instead; the last entry has a UTF-16BE title and
    # no destination at all.
    pages = [
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 6 0 R >> >> /Contents {12 + index} 0 R >>".encode()
        for index in range(3)
    ]
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R /PageMode /UseOutlines >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        *pages,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Outlines /First 8 0 R /Last 11 0 R /Count 4 >>",
        b"<< /Title (Chapter 1) /Parent 7 0 R /Next 10 0 R /First 9 0 R /Last 9 0 R /Count 1 /Dest [3 0 R /Fit] >>",
        b"<< /Title (Section 1.1) /Parent 8 0 R /Dest [4 0 R /XYZ 0 400 0] >>",
        b"<< /Title (Chapter 2) /Parent 7 0 R /Prev 8 0 R /Next 11 0 R /A << /S /GoTo /D [5 0 R /Fit] >> >>",
        b"<< /Title <FEFF005200E900730075006D00E9> /Parent 7 0 R /Prev 10 0 R >>",
        *[stream(f"BT /F1 14 Tf 30 340 Td (Outline probe page {page}) Tj ET".encode()) for page in range(1, 4)],
        b"<< /Title (GlassPDF outline probe) /Author (GlassWork fixtures) /Subject (Outline and metadata reads) "
        b"/Keywords (outline, metadata) /Creator (generate.py) /Producer (GlassPDF fixture generator) "
        b"/CreationDate (D:20260928120000Z) /ModDate (D:20260929080000Z) >>",
    ], trailer_extra=b" /Info 15 0 R")


def choice_form():
    # A combo box, a list box and a three-widget radio group on one page.
    # The choice fields carry no /AP: NeedAppearances asks the viewer to
    # draw them. Each radio widget has its own on-state name and appearance,
    # and an /MK border: PDFium regenerates radio appearances under
    # NeedAppearances, and without /MK /BC it drew the off state blank.
    radio_on = stream(b"0 0 0 rg 4 4 8 8 re f 0 0 0 RG 0.5 0.5 15 15 re S", b"/Type /XObject /Subtype /Form /BBox [0 0 16 16]")
    radio_off = stream(b"0 0 0 RG 0.5 0.5 15 15 re S", b"/Type /XObject /Subtype /Form /BBox [0 0 16 16]")
    radios = [
        f"<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [{120 + 60 * index} 180 {136 + 60 * index} 196] "
        f"/P 3 0 R /F 4 /AS /Off /MK << /BC [0 0 0] /BG [1 1 1] /CA (l) >> "
        f"/AP << /N << /{state} 12 0 R /Off 13 0 R >> >> >>".encode()
        for index, state in enumerate(["Basic", "Plus", "Pro"])
    ]
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 7 0 R 8 0 R] /NeedAppearances true "
        b"/DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 5 0 R >> >> "
        b"/Contents 4 0 R /Annots [6 0 R 7 0 R 9 0 R 10 0 R 11 0 R] >>",
        stream(b"BT /F1 14 Tf 30 370 Td (Choice form fixture) Tj ET "
               b"BT /F1 12 Tf 30 326 Td (Color) Tj ET BT /F1 12 Tf 30 280 Td (Size) Tj ET "
               b"BT /F1 12 Tf 30 184 Td (Plan) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (Color) /Opt [(Red) (Green) (Blue)] /V (Red) "
        b"/DA (/Helv 12 Tf 0 g) /Rect [120 320 270 344] /P 3 0 R /F 4 /MK << /BG [1 1 1] /BC [0 0 0] >> >>",
        b"<< /Type /Annot /Subtype /Widget /FT /Ch /T (Size) /Opt [(Small) (Medium) (Large)] /V (Medium) "
        b"/DA (/Helv 12 Tf 0 g) /Rect [120 230 270 300] /P 3 0 R /F 4 /MK << /BG [1 1 1] /BC [0 0 0] >> >>",
        b"<< /FT /Btn /Ff 49152 /T (Plan) /Kids [9 0 R 10 0 R 11 0 R] /V /Off >>",
        *radios,
        radio_on,
        radio_off,
    ])


def tagged():
    # A tagged page: /MarkInfo /Marked true, a StructTreeRoot whose Document
    # element holds an H1, a P and a Figure, each owning one marked-content
    # sequence (MCID 0, 1, 2) of the page's content, and a ParentTree
    # mapping the page's /StructParents 0 back to them. The Figure carries
    # /Alt; the H1 a /T and an /ID; the P /ActualText and its own /Lang.
    return pdf([
        b"<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R /Lang (en-US) >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> "
        b"/Contents 5 0 R /StructParents 0 >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        stream(b"/H1 << /MCID 0 >> BDC BT /F1 18 Tf 30 340 Td (Tagged heading) Tj ET EMC\n"
               b"/P << /MCID 1 >> BDC BT /F1 12 Tf 30 310 Td (Tagged paragraph text.) Tj ET EMC\n"
               b"/Figure << /MCID 2 >> BDC 0.2 0.4 0.8 rg 30 200 100 80 re f EMC"),
        b"<< /Type /StructTreeRoot /K [7 0 R] /ParentTree 11 0 R /ParentTreeNextKey 1 >>",
        b"<< /Type /StructElem /S /Document /P 6 0 R /K [8 0 R 9 0 R 10 0 R] >>",
        b"<< /Type /StructElem /S /H1 /P 7 0 R /Pg 3 0 R /K 0 /T (Heading title) /ID (heading-1) >>",
        b"<< /Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 1 /ActualText (Tagged paragraph text.) /Lang (en-GB) >>",
        b"<< /Type /StructElem /S /Figure /P 7 0 R /Pg 3 0 R /K 2 /Alt (A blue rectangle) >>",
        b"<< /Nums [0 [8 0 R 9 0 R 10 0 R]] >>",
    ])


DESCRIPTIONS = {
    "overlapping-text.pdf": (
        "Original table with tightly positioned mixed-font glyphs, repeated words, "
        "and a rotated word. Segment rectangles overlap; source characters do not repeat.",
        "Positioned text preserves each source character once, signed values and "
        "legitimate repeats; table cells and search anchors retain geometry; reads do not alter raster.",
    ),
    "linked-annotated.pdf": (
        "Two pages: roman/decimal page labels, a 90-degree rotated second page, "
        "URI and internal-destination links, and a sticky-note annotation with metadata.",
        "Pages, labels, rotation, links and annotation metadata survive reads; "
        "anchors resolve; source bytes are preserved by reads.",
    ),
    "filled-form.pdf": (
        "Prefilled text form field with NeedAppearances and an appearance stream.",
        "form_fields lists Name=Fixture Person; fill_form round-trips the value.",
    ),
    "unsigned-widget.pdf": (
        "Empty signature widget: no value, no appearance stream.",
        "Widget is listed with an empty value; the document stays editable.",
    ),
    "signature-value.pdf": (
        "Signature widget carrying a placeholder (intentionally invalid) CMS value.",
        "Signature presence is detected (presence probe only, not cryptographic "
        "verification); rewrites are refused.",
    ),
    "mixed-signatures.pdf": (
        "Empty signature widget first, signed signature value second.",
        "An empty first widget must not hide a later signature value; edits are refused.",
    ),
    "scan.pdf": (
        "Authored image-only page: four opaque RGB quadrants, no text layer.",
        "Render golden matches the four quadrants exactly; text extraction and "
        "search yield nothing; no table candidates.",
    ),
    "long.pdf": (
        "120-page text document with a per-page needle.",
        "Bounded open/search/render timing; search is bounded and the last page renders.",
    ),
    "malformed.pdf": (
        "Not a PDF: garbage bytes with a %%EOF trailer.",
        "Open fails cleanly; invalid page requests fail cleanly; never hangs.",
    ),
    "encrypted-user.pdf": (
        "V=1 RC4 (40-bit) encryption; user password 'glasspdf', distinct owner "
        "password 'glass-owner-probe'. All strings and streams are encrypted.",
        "Opens with the user password and fails with a wrong one; text extracts "
        "once opened; the probe text is absent from the raw bytes.",
    ),
    "encrypted-owner-only.pdf": (
        "V=1 RC4 (40-bit) encryption; empty user password, owner password "
        "'ownerpass', permissions deny printing (P=-8).",
        "Opens without a password; the permissions flag reports printing denied.",
    ),
    "encrypted-no-changes.pdf": (
        "V=1 RC4 (40-bit) encryption; empty user password, owner password "
        "'ownerpass', permissions allow printing and copying but deny modifying, "
        "assembling, annotating and form filling (P=-44).",
        "Opens without a password and reads; capabilities report no edits; every "
        "GlassPDF write refuses naming the denied permission.",
    ),
    "encrypted-r3-fill-only.pdf": (
        "V=2 R=3 RC4 (128-bit) encryption; empty user password, owner password "
        "'ownerpass'; of the permission bits only bit 9 (fill form fields) is set "
        "(P=-3648).",
        "Opens without a password; permissions report fillForms only; capabilities "
        "report edits but not annotations; every other write refuses by name.",
    ),
    "encrypted-r3-form.pdf": (
        "V=2 R=3 RC4 (128-bit) encryption; empty user password, owner password "
        "'ownerpass'; only bit 9 (fill form fields) is set (P=-3648); one text "
        "field Name holding an encrypted value.",
        "Opens without a password; fill_form fills Name, the output keeps "
        "/Encrypt and the source /P, the value is absent from its raw bytes and "
        "reads back; every other write refuses.",
    ),
    "encrypted-r3-annotate-only.pdf": (
        "V=2 R=3 RC4 (128-bit) encryption; empty user password, owner password "
        "'ownerpass'; of the permission bits only bit 6 (annotate, which also grants "
        "form filling) is set (P=-3872).",
        "Opens without a password; permissions report annotate and fillForms; an "
        "annotation saves and the output keeps the source's encryption and /P.",
    ),
    "encrypted-r3-assemble-only.pdf": (
        "V=2 R=3 RC4 (128-bit) encryption; empty user password, owner password "
        "'ownerpass'; of the permission bits only bit 11 (assemble) is set "
        "(P=-2880).",
        "Opens without a password; permissions report assemble only; capabilities "
        "report no edits; rotate saves and keeps the encryption; split refuses.",
    ),
    "outline-metadata.pdf": (
        "Three pages with a nested outline (Chapter 1 > Section 1.1 by /Dest, Chapter 2 "
        "by a GoTo action, a UTF-16BE titled entry with no destination) and an /Info "
        "dictionary carrying every standard key, /ModDate included.",
        "outline lists four entries depth-first with depths 0, 1, 0, 0 and pages 1, 2, 3 "
        "and none; metadata reads every /Info value, the modification date included.",
    ),
    "choice-form.pdf": (
        "A combo box 'Color' (Red, Green, Blue; value Red), a list box 'Size' (Small, "
        "Medium, Large; value Medium) and a radio group 'Plan' of three widgets sharing "
        "one name (on-states Basic, Plus, Pro; none on), with NeedAppearances true.",
        "form_fields lists Color and Size with their values; selecting Green through "
        "PdfPage::form_field_select_option_at reads back after save and reopen and "
        "draws new ink in the Color widget.",
    ),
    "tagged.pdf": (
        "A tagged page (/MarkInfo /Marked true): a Document element holding an H1 with "
        "/T and /ID, a P with /ActualText and /Lang, and a Figure with /Alt, each owning "
        "one marked-content sequence (MCID 0, 1, 2) through a ParentTree.",
        "structure(1) is tagged and lists Document, H1, P and Figure pre-order with "
        "depths 0, 1, 1, 1, the Figure's alt text and MCIDs 0, 1, 2.",
    ),
    "font-no-tounicode.pdf": (
        "WinAnsi-encoded Base14 font with deliberately no ToUnicode CMap.",
        "Text extraction falls back to WinAnsiEncoding and returns the probe string.",
    ),
    "font-type3.pdf": (
        "Minimal Type3 font: two glyph CharProcs (stroked triangle, filled "
        "rectangle) selected through a Differences encoding.",
        "Font parses without crashing; glyph widths resolve; page content reads.",
    ),
    "image-only.pdf": (
        "Single page whose content is one 2x2 RGB image XObject; no text operators.",
        "Text extraction and search yield nothing; the image XObject is enumerable.",
    ),
    "malformed-bad-xref.pdf": (
        "Valid objects with every in-use xref offset zeroed.",
        "Readers with xref recovery still open it; strict parsers fail cleanly.",
    ),
    "malformed-truncated.pdf": (
        "A valid 120-page document cut at two-thirds: mid-object, no %%EOF.",
        "Open fails cleanly or recovers partial pages; never hangs.",
    ),
}


def main():
    outs = [OUT] + ([HOST_OUT] if HOST_OUT.parent.is_dir() else [])
    files = {
        "overlapping-text.pdf": overlapping_text(),
        "linked-annotated.pdf": linked_annotated(),
        "filled-form.pdf": form(),
        "unsigned-widget.pdf": form(signature=True),
        "signature-value.pdf": form(signature=True, signed=True),
        "mixed-signatures.pdf": form(signature=True, signed=True, unsigned_first=True),
        "scan.pdf": scan(),
        "long.pdf": long_document(),
        "malformed.pdf": b"%PDF-1.7\nnot a page tree or a recoverable xref\n%%EOF\n",
        "encrypted-user.pdf": encrypted_user(),
        "encrypted-owner-only.pdf": encrypted_owner_only(),
        "encrypted-no-changes.pdf": encrypted_no_changes(),
        "encrypted-r3-fill-only.pdf": encrypted_r3_fill_only(),
        "encrypted-r3-form.pdf": encrypted_r3_form(),
        "encrypted-r3-annotate-only.pdf": encrypted_r3_annotate_only(),
        "encrypted-r3-assemble-only.pdf": encrypted_r3_assemble_only(),
        "outline-metadata.pdf": outline_metadata(),
        "choice-form.pdf": choice_form(),
        "tagged.pdf": tagged(),
        "font-no-tounicode.pdf": font_no_tounicode(),
        "font-type3.pdf": font_type3(),
        "image-only.pdf": image_only(),
        "malformed-bad-xref.pdf": malformed_bad_xref(),
        "malformed-truncated.pdf": malformed_truncated(),
    }
    for out in outs:
        out.mkdir(exist_ok=True)
        for name, data in files.items():
            (out / name).write_bytes(data)
    manifest = {}
    for name in sorted(files):
        data = files[name]
        description, expectations = DESCRIPTIONS[name]
        manifest[name] = {
            "bytes": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
            "description": description,
            "expectations": expectations,
        }
    for out in outs:
        (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        print("wrote", out)


if __name__ == "__main__":
    main()
