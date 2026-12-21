"""Synthetic reference/mutant regression for missing saved widget appearances."""

import tempfile
import unittest
from pathlib import Path
import pypdf
from pypdf.generic import (
    DictionaryObject,
    NameObject,
    TextStringObject,
    DecodedStreamObject,
    ArrayObject,
    NumberObject,
)
from native_verify import missing_widget_appearances


class AppearanceRegressionTests(unittest.TestCase):
    def write(self, path, appearance):
        writer = pypdf.PdfWriter()
        page = writer.add_blank_page(300, 400)
        widget = DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Annot"),
                NameObject("/Subtype"): NameObject("/Widget"),
                NameObject("/FT"): NameObject("/Tx"),
                NameObject("/T"): TextStringObject("Name"),
                NameObject("/V"): TextStringObject("Ada Lovelace"),
                NameObject("/Rect"): ArrayObject(
                    [NumberObject(n) for n in [30, 280, 270, 305]]
                ),
            }
        )
        if appearance:
            stream = DecodedStreamObject()
            stream.set_data(b"q BT /Helvetica 12 Tf 2 8 Td (Ada Lovelace) Tj ET Q")
            stream.update(
                {
                    NameObject("/Subtype"): NameObject("/Form"),
                    NameObject("/BBox"): ArrayObject(
                        [NumberObject(n) for n in [0, 0, 240, 25]]
                    ),
                }
            )
            widget[NameObject("/AP")] = writer._add_object(
                DictionaryObject({NameObject("/N"): writer._add_object(stream)})
            )
        field = writer._add_object(widget)
        page[NameObject("/Annots")] = ArrayObject([field])
        writer._root_object[NameObject("/AcroForm")] = writer._add_object(
            DictionaryObject({NameObject("/Fields"): ArrayObject([field])})
        )
        writer.write(path)

    def test_semantic_pass_does_not_hide_portability_failure(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "mutant.pdf"
            self.write(path, False)
            self.assertEqual(
                pypdf.PdfReader(path).get_fields()["Name"]["/V"], "Ada Lovelace"
            )
            self.assertEqual(missing_widget_appearances(path), ["Name"])

    def test_reference_with_indirect_appearance_is_recognized(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "reference.pdf"
            self.write(path, True)
            self.assertEqual(missing_widget_appearances(path), [])


if __name__ == "__main__":
    unittest.main()
