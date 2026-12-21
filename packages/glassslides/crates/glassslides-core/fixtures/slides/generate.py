"""Deterministic PresentationML corpus built from python-pptx's Office template.
Run with python-pptx 1.x; no customer documents or network input.
template.pptx is raw output with a 4:3 master: pass it through
normalize_template.py, which writes the product asset (see README.md).
"""
from pathlib import Path
from io import BytesIO
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED, ZIP_STORED
from pptx import Presentation
from pptx.util import Inches, Pt
from pptx.dml.color import RGBColor
from pptx.enum.shapes import MSO_SHAPE
from PIL import Image

OUT = Path(__file__).parent
image_bytes = BytesIO(); Image.new('RGB', (8, 8), (220, 50, 70)).save(image_bytes, format='PNG')
PNG = image_bytes.getvalue()

def save(prs, name, extra=False):
    data = BytesIO(); prs.save(data)
    with ZipFile(data) as src, ZipFile(OUT / name, 'w') as dst:
        for index, item in enumerate(src.infolist()):
            value = src.read(item.filename)
            entry = ZipInfo(item.filename, (2026, 1, 1, 0, 0, 0))
            entry.compress_type = ZIP_STORED if index % 5 == 0 else ZIP_DEFLATED
            dst.writestr(entry, value)
        if extra:
            dst.writestr(ZipInfo('ppt/glasswork-opaque.bin', (2026,1,1,0,0,0)), b'opaque-retained-payload')
            dst.writestr(ZipInfo('ppt/vbaProject.bin', (2026,1,1,0,0,0)), b'inert-macro-fixture-never-executed')

prs = Presentation(); prs.slide_width=Inches(10); prs.slide_height=Inches(5.625)
slide=prs.slides.add_slide(prs.slide_layouts[1]); slide.shapes.title.text='Title'
slide.shapes.title.left=Inches(.5); slide.shapes.title.top=Inches(.3)
slide.shapes.title.width=Inches(9); slide.shapes.title.height=Inches(.7)
body=slide.placeholders[1]; body.text='Body'; body.left=Inches(.5); body.top=Inches(1.2); body.width=Inches(9); body.height=Inches(3.8)
slide.notes_slide.notes_text_frame.text='Notes'
save(prs, 'template.pptx')
slide.shapes.title.text='Quarterly results — actual source'
body.text='Revenue increased 12%\nCash generation improved'
body.text_frame.paragraphs[0].runs[0].font.size=Pt(24)
box=slide.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(6), Inches(3), Inches(2), Inches(.8))
box.text='Retained geometry'; box.fill.solid(); box.fill.fore_color.rgb=RGBColor(30,90,150)
slide.shapes.add_picture(BytesIO(PNG), Inches(.5), Inches(4.7), width=Inches(.4), height=Inches(.4))
slide.notes_slide.notes_text_frame.text='Original speaker note & source context'
second=prs.slides.add_slide(prs.slide_layouts[5]); second.shapes.title.text='Table and link'
table=second.shapes.add_table(2, 2, Inches(.5), Inches(1.2), Inches(5), Inches(1.5)).table
table.cell(0,0).text='Metric'; table.cell(0,1).text='Value'; table.cell(1,0).text='Revenue'; table.cell(1,1).text='120'
linked=second.shapes.add_textbox(Inches(.5), Inches(3), Inches(4), Inches(.5)); run=linked.text_frame.paragraphs[0].add_run(); run.text='Source link'; run.hyperlink.address='https://example.com/report'
second.notes_slide.notes_text_frame.text='Second note'
save(prs, 'report.pptx', True)
# Presentation order differs from ZIP/part numbering. Regression for stable anchors.
from lxml import etree
with ZipFile(OUT/'report.pptx') as src, ZipFile(OUT/'reordered.pptx','w') as dst:
    for item in src.infolist():
        value=src.read(item.filename)
        if item.filename=='ppt/presentation.xml':
            root=etree.fromstring(value); ids=root.find('{http://schemas.openxmlformats.org/presentationml/2006/main}sldIdLst'); ids.insert(0,ids[-1]); value=etree.tostring(root,xml_declaration=True,encoding='UTF-8',standalone=True)
        dst.writestr(item,value)
print('Generated template.pptx, report.pptx, reordered.pptx')
