import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync, copyFileSync, rmSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import JSZip from 'jszip';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const sdk = resolve(root, '../glassdocx');
const fixtures = resolve(sdk, 'crates/glassdocx-core/fixtures/docx');
const output = resolve(root, '.test-fixtures');
mkdirSync(output, { recursive: true });
// Toolchains may be installed outside ~/.cargo (notably hosted macOS runners).
const cargo = process.env.CARGO ?? 'cargo';
const manifest = resolve(sdk, 'Cargo.toml');
execFileSync(cargo, ['build', '--locked', '--quiet', '--manifest-path', manifest, '--bin', 'glassdocx'], { stdio: 'inherit' });
const workspace = JSON.parse(execFileSync(cargo, ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', manifest], { encoding: 'utf8' }));
const cli = resolve(workspace.target_directory, 'debug', process.platform === 'win32' ? 'glassdocx.exe' : 'glassdocx');
function inspect(source, name) {
  const inspected = execFileSync(cli, ['inspect', source], { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
  const document = JSON.parse(inspected);
  if (document.revision.byte_size !== readFileSync(source).length) throw new Error(`Core revision mismatch for ${name}`);
  writeFileSync(resolve(output, `${name}.json`), JSON.stringify(document));
  copyFileSync(source, resolve(output, name));
}

for (const name of ['report.docx', 'review.docx', 'long.docx', 'nested-textbox.docx', 'alternatecontent-textbox.docx', 'notes-fields.docx', 'moves.docx', 'drawings.docx', 'contained-note-marks.docx', 'sections.docx', 'running-header.docx']) inspect(resolve(fixtures, name), name);
const generated = mkdtempSync(resolve(tmpdir(), 'glassdocx-viewer-native-'));
try {
  execFileSync(cargo, ['run', '--locked', '--quiet', '--manifest-path', resolve(sdk, 'Cargo.toml'), '-p', 'glassdocx-core', '--example', 'native_cases', '--', generated], { stdio: 'pipe' });
  for (const name of ['lists.docx', 'exact-selection-tracked.docx', 'native-comment-reply.docx', 'nested-textbox-edited.docx', 'alternatecontent-textbox-edited.docx', 'header-and-images.docx', 'authoring-list-levels.docx']) inspect(resolve(generated, name), name);
  /** `edits` applied by the core to `source`, verified, and saved as `name`. */
  const saveEdited = (source, revision, edits, name) => {
    const transaction = resolve(generated, `${name}.json`);
    writeFileSync(transaction, JSON.stringify({ base_revision: revision, track_changes: false, author: 'viewer-tests', date: '2026-09-28T00:00:00Z', edits }));
    const saved = resolve(generated, name);
    const applied = JSON.parse(execFileSync(cli, ['apply', source, transaction, saved], { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 }));
    if (!applied.receipt.verification.passed) throw new Error(`${name}: ${applied.receipt.verification.checks_failed.join('; ')}`);
    inspect(saved, name);
  };
  // Shift+Enter as the core saves it — typed "\n" — once inside a paragraph
  // and once ending one, so a test can read the renderer's own <br> back.
  const report = JSON.parse(readFileSync(resolve(output, 'report.docx.json'), 'utf8'));
  const anchor = (text) => report.descriptor.paragraphs.find((paragraph) => paragraph.text === text).anchor;
  saveEdited(resolve(fixtures, 'report.docx'), report.revision, [
    { op: 'insert_text', anchor: anchor('Bulleted beta'), offset: 8, text: '\n' },
    { op: 'insert_text', anchor: anchor('Bulleted gamma'), offset: 14, text: '\n' },
  ], 'line-breaks.docx');
  // Ctrl+Enter as the core saves it: a page break inside a paragraph, which
  // the renderer then draws as two `<p>`, one on each page.
  saveEdited(resolve(fixtures, 'report.docx'), report.revision, [
    { op: 'insert_break', anchor: anchor('Bookmarked terms paragraph.'), offset: 10, kind: 'page' },
  ], 'page-break.docx');
  // A header paragraph holding a picture and text: letterhead.docx's logo
  // with a caption typed after it.
  const letterhead = JSON.parse(execFileSync(cli, ['inspect', resolve(fixtures, 'letterhead.docx')], { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 }));
  const logo = letterhead.descriptor.paragraphs.find((paragraph) => paragraph.part_kind === 'header' && paragraph.text === '');
  saveEdited(resolve(fixtures, 'letterhead.docx'), letterhead.revision, [
    { op: 'insert_text', anchor: logo.anchor, offset: 0, text: 'Acme logo', after_objects: 1 },
  ], 'header-picture-caption.docx');
  // A new, empty default header as the core creates one (a blank
  // set_header_footer where none shows), for a caret to go into.
  const review = JSON.parse(readFileSync(resolve(output, 'review.docx.json'), 'utf8'));
  saveEdited(resolve(fixtures, 'review.docx'), review.revision, [
    { op: 'set_header_footer', kind: 'header', text: '', page_number: false, alignment: null },
  ], 'blank-header.docx');
  const flowing = await JSZip.loadAsync(readFileSync(resolve(fixtures, 'report.docx')));
  const body = Array.from({ length: 120 }, (_, i) => `<w:p><w:r><w:t>Paragraph ${i}</w:t></w:r></w:p>`).join('');
  const documentXml = await flowing.file('word/document.xml').async('string');
  flowing.file('word/document.xml', documentXml.replace(/<w:body>[\s\S]*<w:sectPr/, `<w:body>${body}<w:sectPr`));
  const flowingPath = resolve(generated, 'flowing.docx');
  writeFileSync(flowingPath, await flowing.generateAsync({ type: 'nodebuffer' }));
  inspect(flowingPath, 'flowing.docx');
  // sections.docx with Different Odd & Even Pages turned off: its even-page
  // header part stays, and even pages show the default one.
  const sections = JSON.parse(readFileSync(resolve(output, 'sections.docx.json'), 'utf8'));
  saveEdited(resolve(fixtures, 'sections.docx'), sections.revision, [
    { op: 'set_header_footer_options', different_odd_even: false },
  ], 'odd-even-off.docx');
  // Different First Page turned on where no first-page header or footer is
  // declared: report.docx's page 1 shows none, as Word's does, and
  // sections.docx's section 2 shows section 1's first-page header.
  saveEdited(resolve(fixtures, 'report.docx'), report.revision, [
    { op: 'set_header_footer_options', different_first_page: true },
  ], 'title-page-unset.docx');
  saveEdited(resolve(fixtures, 'sections.docx'), sections.revision, [
    { op: 'set_header_footer_options', section: 1, different_first_page: true },
  ], 'title-page-linked.docx');
  // running-header.docx with its default header emptied (Word's Remove
  // Header): one empty paragraph drawn on each of three pages.
  const running = JSON.parse(readFileSync(resolve(output, 'running-header.docx.json'), 'utf8'));
  saveEdited(resolve(fixtures, 'running-header.docx'), running.revision, [
    { op: 'set_header_footer', kind: 'header', text: '', page_number: false, alignment: null },
  ], 'blank-running-header.docx');
  // sections.docx with its first-page header reading as its default one:
  // two parts, the same words.
  const same = await JSZip.loadAsync(readFileSync(resolve(fixtures, 'sections.docx')));
  const firstPage = await same.file('word/header2.xml').async('string');
  if (!firstPage.includes('First-page header')) throw new Error('same-headers.docx: word/header2.xml was not patched');
  same.file('word/header2.xml', firstPage.replace('First-page header', 'Default header'));
  const sameHeaders = resolve(generated, 'same-headers.docx');
  writeFileSync(sameHeaders, await same.generateAsync({ type: 'nodebuffer', compression: 'DEFLATE' }));
  inspect(sameHeaders, 'same-headers.docx');
  // `w:cr` (ECMA-376 17.3.3.4), which no core operation writes: report.docx
  // with a carriage return inside a text run in the body, header and footer,
  // and one in a run of its own in the body.
  const cr = '<w:r><w:t>Alpha</w:t><w:cr/><w:t xml:space="preserve">Bravo</w:t></w:r>';
  const parts = {
    'word/document.xml': (xml) => xml.replace(/<w:sectPr(?![\s\S]*<w:sectPr)/, `<w:p w14:paraId="0C0C0C01">${cr}</w:p>`
      + '<w:p w14:paraId="0C0C0C02"><w:r><w:t>One</w:t></w:r><w:r><w:cr/></w:r><w:r><w:t>Two</w:t></w:r><w:r><w:t>Three</w:t></w:r></w:p>$&'),
    'word/header1.xml': (xml) => xml.replace('</w:hdr>', `<w:p>${cr}</w:p>$&`),
    'word/footer1.xml': (xml) => xml.replace('</w:ftr>', `<w:p>${cr}</w:p>$&`),
  };
  const zip = await JSZip.loadAsync(readFileSync(resolve(fixtures, 'report.docx')));
  for (const [part, edit] of Object.entries(parts)) {
    const xml = await zip.file(part).async('string');
    const edited = edit(xml);
    if (edited === xml) throw new Error(`carriage-return.docx: ${part} was not patched`);
    zip.file(part, edited);
  }
  const carriageReturn = resolve(generated, 'carriage-return.docx');
  writeFileSync(carriageReturn, await zip.generateAsync({ type: 'nodebuffer', compression: 'DEFLATE' }));
  inspect(carriageReturn, 'carriage-return.docx');
} finally { rmSync(generated, { recursive: true, force: true }); }
