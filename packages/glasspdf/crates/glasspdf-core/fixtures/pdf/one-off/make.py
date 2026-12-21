#!/usr/bin/env python3
"""One-off PDF fixtures: made once by outside software, committed, never regenerated.

Unlike ../generate.py these files are not reproducible byte for byte (an
ephemeral signing key, LibreOffice's timestamps), so the committed bytes and
manifest.json's provenance ARE the record. Each subcommand refuses to replace
a committed file unless --replace is passed, and then prints the old and new
SHA-256: a replacement is a reviewed change, never a silent regeneration.

  make.py signed [--replace]  self-signed-cms-probe.pdf: a hand-built PDF with
                              a detached CMS signature made by the OpenSSL CLI
  make.py rtl [--replace]     rtl-arabic-hebrew.pdf: rtl.fodt exported by
                              LibreOffice headless with a private profile
  make.py verify              re-verify the committed signature with OpenSSL

Both write the SDK copy here and, inside a GlassWork checkout, the host copy
apps/desktop/src-tauri/fixtures/pdf/one-off/ (the .pdf files and
manifest.json), which GlassWork's contract lock
`independent_pdf_corpus_matches_host_corpus` holds byte for byte to this one.
Standard library only, plus OpenSSL and LibreOffice: OPENSSL and SOFFICE
below, overridden by GLASSPDF_OPENSSL and GLASSPDF_SOFFICE.
"""
from pathlib import Path
import datetime
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
# packages/glasspdf/crates/glasspdf-core/fixtures/pdf/one-off -> the repository root.
HOST = Path(__file__).resolve().parents[7] / "apps/desktop/src-tauri/fixtures/pdf/one-off"
OPENSSL = os.environ.get("GLASSPDF_OPENSSL", str(Path.home() / "miniconda3/bin/openssl"))
SOFFICE = os.environ.get("GLASSPDF_SOFFICE", "/Applications/LibreOffice.app/Contents/MacOS/soffice")

SIGNED = "self-signed-cms-probe.pdf"
RTL = "rtl-arabic-hebrew.pdf"
# Room for the DER CMS blob: one RSA-2048 certificate plus one SignerInfo
# measured 1,247 bytes; the rest of /Contents stays zero-filled, as signing
# software leaves it.
CONTENTS_RESERVED = 4096
BYTE_RANGE_WIDTH = 36  # "[0 " + three 10-digit numbers + 2 spaces + "]"


def run(args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, text=True, timeout=120, **kwargs)


def outs():
    return [HERE] + ([HOST] if HOST.parent.is_dir() else [])


def manifest():
    path = HERE / "manifest.json"
    return json.loads(path.read_text()) if path.exists() else {}


def refuse_to_replace(name, replace):
    """Stop before any work when `name` is committed and --replace is absent."""
    old = manifest().get(name)
    if old is not None and not replace:
        sys.exit(f"{name} is committed (sha256 {old['sha256']}); pass --replace to make a new one on purpose")


def publish(name, data, provenance):
    manifest_now = manifest()
    old = manifest_now.get(name)
    new_sha = hashlib.sha256(data).hexdigest()
    if old is not None:
        print(f"replacing {name}: sha256 {old['sha256']} -> {new_sha}")
    manifest_now[name] = {"bytes": len(data), "sha256": new_sha, "provenance": provenance}
    text = json.dumps(dict(sorted(manifest_now.items())), indent=2, ensure_ascii=False) + "\n"
    for out in outs():
        out.mkdir(parents=True, exist_ok=True)
        (out / name).write_bytes(data)
        (out / "manifest.json").write_text(text)
        print("wrote", out / name)


# ---------------------------------------------------------------------------
# signed: a hand-built PDF, a /ByteRange over everything but /Contents, and a
# detached CMS SignedData over those bytes from `openssl cms -sign`.
# ---------------------------------------------------------------------------

def stream(data):
    return b"<< /Length " + str(len(data)).encode() + b" >>\nstream\n" + data + b"\nendstream"


def assemble(objects):
    result = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for index, value in enumerate(objects, 1):
        offsets.append(len(result))
        result += f"{index} 0 obj\n".encode() + value + b"\nendobj\n"
    xref = len(result)
    result += f"xref\n0 {len(offsets) + 1}\n0000000000 65535 f \n".encode()
    result += b"".join(f"{offset:010d} 00000 n \n".encode() for offset in offsets)
    result += f"trailer\n<< /Size {len(offsets) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(result)


def unsigned_probe():
    """Page 1 carries what GlassPDF's representative edits need
    (glasspdf_core::testing::representative_edits): Letter size, the text
    `Name:` and a text field `name`. Unsigned, every one of them applies;
    the signature is the only reason they may refuse."""
    placeholder = b"<" + b"0" * (2 * CONTENTS_RESERVED) + b">"
    byte_range = b"[0 0 0 0]".ljust(BYTE_RANGE_WIDTH)
    return assemble([
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R "
        b"/Resources << /Font << /Helv 6 0 R >> >> /Annots [7 0 R 8 0 R] >>",
        b"<< /Fields [7 0 R 8 0 R] /SigFlags 3 /DA (/Helv 0 Tf 0 g) "
        b"/DR << /Font << /Helv 6 0 R >> >> /NeedAppearances true >>",
        stream(b"BT /Helv 12 Tf 72 700 Td (Name:) Tj 0 -60 Td "
               b"(GlassPDF self-signed CMS probe: every rewrite must refuse.) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 690 400 715] /F 4 "
        b"/DA (/Helv 10 Tf 0 g) /P 3 0 R /MK << /BC [0 0 0] >> >>",
        # Invisible (zero /Rect), printed and locked, as signing software
        # writes an approval signature without an appearance.
        b"<< /Type /Annot /Subtype /Widget /FT /Sig /T (Signature) /Rect [0 0 0 0] /F 132 "
        b"/P 3 0 R /V 9 0 R >>",
        b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached "
        b"/Name (GlassPDF self-signed CMS probe) "
        b"/Reason (Probe: GlassPDF refuses every rewrite of a signed PDF) "
        b"/M (D:20260929000000Z) /ByteRange " + byte_range + b" /Contents " + placeholder + b" >>",
    ])


def byte_range_of(pdf):
    match = re.search(rb"/ByteRange (\[0 (\d+) (\d+) (\d+)\] *)", pdf)
    start, gap_end, tail = (int(match.group(i)) for i in (2, 3, 4))
    return match, [0, start, gap_end, tail]


def signed_content(pdf, byte_range):
    _, start, gap_end, tail = byte_range
    return pdf[:start] + pdf[gap_end:gap_end + tail]


def cms_der(pdf, byte_range):
    """The DER blob in /Contents, without the zero fill after it."""
    _, start, gap_end, _ = byte_range
    blob = bytes.fromhex(pdf[start + 1:gap_end - 1].decode())
    assert blob[0] == 0x30 and blob[1] == 0x82, "CMS DER must open with a long-form SEQUENCE"
    return blob[:4 + int.from_bytes(blob[2:4], "big")]


def openssl_verify(der, content, work):
    (work / "verify.der").write_bytes(der)
    (work / "verify.bin").write_bytes(content)
    # -noverify skips the certificate chain (the certificate is self-signed);
    # the signature over the content is still checked.
    result = run([OPENSSL, "cms", "-verify", "-binary", "-inform", "DER",
                  "-in", str(work / "verify.der"), "-content", str(work / "verify.bin"),
                  "-noverify", "-out", os.devnull])
    return (result.stdout + result.stderr).strip()


def make_signed(replace):
    refuse_to_replace(SIGNED, replace)
    pdf = bytearray(unsigned_probe())
    lt = pdf.index(b"/Contents <") + len(b"/Contents ")
    gt = pdf.index(b">", lt)
    byte_range = [0, lt, gt + 1, len(pdf) - (gt + 1)]
    match, _ = byte_range_of(bytes(pdf))
    filled = f"[0 {byte_range[1]} {byte_range[2]} {byte_range[3]}]".encode().ljust(BYTE_RANGE_WIDTH)
    # Same width as the placeholder, so no offset (xref, /Contents) moves.
    pdf[match.start(1):match.start(1) + BYTE_RANGE_WIDTH] = filled
    content = signed_content(bytes(pdf), byte_range)
    version = run([OPENSSL, "version"]).stdout.strip()
    with tempfile.TemporaryDirectory(prefix="glasspdf-signing-") as temp:
        work = Path(temp)
        # An ephemeral RSA-2048 key and self-signed certificate. They live
        # only in this temporary directory, outside the repository, and are
        # deleted with it; the committed file holds the certificate (public)
        # inside the CMS blob and no private key.
        run([OPENSSL, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "3650",
             "-subj", "/CN=GlassPDF self-signed CMS probe",
             "-keyout", str(work / "signer.key"), "-out", str(work / "signer.crt")])
        (work / "content.bin").write_bytes(content)
        run([OPENSSL, "cms", "-sign", "-binary", "-noattr", "-md", "sha256",
             "-in", str(work / "content.bin"), "-signer", str(work / "signer.crt"),
             "-inkey", str(work / "signer.key"), "-outform", "DER", "-out", str(work / "cms.der")])
        der = (work / "cms.der").read_bytes()
        assert len(der) <= CONTENTS_RESERVED, f"CMS blob {len(der)} bytes exceeds the reservation"
        hex_der = der.hex().encode()  # lowercase, as the placeholder
        pdf[lt + 1:lt + 1 + len(hex_der)] = hex_der
        data = bytes(pdf)
        # Verify what is committed: re-read the ByteRange and /Contents from
        # the final bytes rather than trusting the values used to write them.
        _, final_range = byte_range_of(data)
        assert final_range == byte_range and final_range[2] + final_range[3] == len(data)
        verified = openssl_verify(cms_der(data, final_range), signed_content(data, final_range), work)
    assert "Verification successful" in verified, verified
    publish(SIGNED, data, {
        "what": "Self-signed CMS probe. A PDF hand-built by make.py, signed with the OpenSSL CLI: "
                "a cryptographically valid detached CMS signature, NOT a file from signing "
                "software. It proves GlassPDF refuses rewrites of a genuinely signed file; "
                "interoperability with signing software (README certification row 5, an "
                "Acrobat-signed PDF) is not run.",
        "made_by": "one-off/make.py signed",
        "made_on": datetime.date.today().isoformat(),
        # The version only: the binary's path names the machine that ran it.
        "openssl": version,
        "signer": "CN=GlassPDF self-signed CMS probe; an ephemeral RSA-2048 pair made in a "
                  "temporary directory outside the repository and deleted with it. No private "
                  "material is committed; the certificate inside the CMS blob is public.",
        "signature": "/SubFilter /adbe.pkcs7.detached; CMS SignedData, detached, SHA-256, "
                     "no signed attributes (openssl cms -sign -binary -noattr -md sha256 -outform DER)",
        "byte_range": byte_range,
        "cms_der_bytes": len(der),
        "contents_reserved_bytes": CONTENTS_RESERVED,
        "signed_content_sha256": hashlib.sha256(content).hexdigest(),
        "openssl_verify_at_generation": verified,
        "verify_again": "python3 make.py verify",
    })


def verify():
    data = (HERE / SIGNED).read_bytes()
    _, byte_range = byte_range_of(data)
    with tempfile.TemporaryDirectory(prefix="glasspdf-verify-") as temp:
        print(openssl_verify(cms_der(data, byte_range), signed_content(data, byte_range), Path(temp)))


# ---------------------------------------------------------------------------
# rtl: LibreOffice's own PDF export of Arabic and Hebrew set in the Noto faces
# LibreOffice bundles.
# ---------------------------------------------------------------------------

def make_rtl(replace):
    refuse_to_replace(RTL, replace)
    source = HERE / "rtl.fodt"
    fonts = Path(SOFFICE).resolve().parents[1] / "Resources/fonts/truetype"
    faces = {face: hashlib.sha256((fonts / face).read_bytes()).hexdigest()
             for face in ("NotoSansArabic-Regular.ttf", "NotoSansHebrew-Regular.ttf")}
    with tempfile.TemporaryDirectory(prefix="glasspdf-lo-") as temp:
        work = Path(temp)
        # A private profile on every call: without one soffice hands the
        # conversion to a LibreOffice the user is running, with that
        # instance's settings.
        private = [SOFFICE, f"-env:UserInstallation={(work / 'profile').as_uri()}"]
        version = run(private + ["--version"]).stdout.strip()
        run(private + ["--headless", "--nologo", "--nodefault", "--norestore", "--nolockcheck",
                       "--convert-to", "pdf", "--outdir", str(work), str(source)])
        data = (work / "rtl.pdf").read_bytes()
    publish(RTL, data, {
        "what": "LibreOffice's own PDF export of rtl.fodt: one Hebrew and one Arabic paragraph, "
                "right-to-left, in the Noto Sans Hebrew and Noto Sans Arabic faces LibreOffice "
                "bundles (SIL OFL 1.1; the export embeds subsets of them).",
        "made_by": "one-off/make.py rtl",
        "made_on": datetime.date.today().isoformat(),
        "software": f"{version}, headless, private -env:UserInstallation profile, --convert-to pdf",
        "source": "one-off/rtl.fodt, sha256 " + hashlib.sha256(source.read_bytes()).hexdigest(),
        "font_files_sha256": faces,
    })


def main():
    args = sys.argv[1:]
    replace = "--replace" in args
    command = next((arg for arg in args if not arg.startswith("--")), "")
    if command == "signed":
        make_signed(replace)
    elif command == "rtl":
        make_rtl(replace)
    elif command == "verify":
        verify()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
