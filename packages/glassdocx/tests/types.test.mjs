import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const publicSource = readFileSync(resolve(root, 'src/types.ts'), 'utf8');
const parsed = ts.createSourceFile('types.ts', publicSource, ts.ScriptTarget.Latest, true);
// Every core module, not a hand-kept list: a struct in a module added later
// is locked the day it lands.
const coreDirectory = resolve(root, 'crates/glassdocx-core/src/glass_docx');
const rust = readdirSync(coreDirectory).filter((file) => file.endsWith('.rs')).sort()
  .map((file) => resolve(coreDirectory, file))
  .concat(resolve(root, 'crates/glass-opc/src/lib.rs'))
  .map((path) => readFileSync(path, 'utf8')).join('\n');
const camel = (value) => value.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase());
const alias = { DocxRevision: 'PackageRevision', DocxPreservationReport: 'PreservationReport' };
// Interfaces with no core struct of their own, and why.
const typeScriptOnly = {
  DocxTextRange: 'the editor selection; the core takes start, end and expected_text as operation fields',
};
// Public core structs src/types.ts does not declare, and why. A new public
// struct must be typed in src/types.ts or named here.
const untypedCoreStructs = {
  DocxDocument: 'Rust document handle, never serialized',
  Package: 'Rust package handle, never serialized',
  PackageLimits: 'not serialized; hosts read DocxResourceLimits',
  OpcError: 'hosts report package errors as messages',
  DocxCreateSpec: 'creation is a Rust, agent and CLI entry point with no TypeScript builder',
  DocxNewParagraph: 'part of DocxCreateSpec',
  DocxBodyImage: 'part of DocxCreateSpec',
  DocxFirstPageHeader: 'part of DocxCreateSpec',
  DocxImagePlacementInspection: 'answers the agent inspect_docx image_placements query; a reader host takes its placements',
  DocxChangeSummary: 'DocxOperationOutcome.changes is typed Record<string, unknown>, so these fields are not locked',
};

test('public TypeScript fields stay aligned with retained-core semantic contracts', () => {
  const checked = [];
  for (const declaration of parsed.statements) {
    if (!ts.isInterfaceDeclaration(declaration)) continue;
    const name = declaration.name.text;
    const coreName = alias[name] ?? name;
    const body = rust.match(new RegExp(`^pub struct ${coreName}\\s*\\{([\\s\\S]*?)\\n\\}`, 'm'))?.[1];
    if (!body) {
      assert.ok(name in typeScriptOnly, `${name} has no core struct: match one or add it to typeScriptOnly with a reason`);
      continue;
    }
    assert.ok(!(name in typeScriptOnly), `${name} now has a core struct; remove it from typeScriptOnly`);
    const coreFields = Array.from(body.matchAll(/\bpub (\w+):/g), (match) => camel(match[1])).sort();
    const publicFields = declaration.members.filter(ts.isPropertySignature).map((member) => member.name.getText(parsed)).filter((field) => name !== 'DocxDescriptor' || field !== 'revision').sort();
    assert.deepEqual(publicFields, coreFields, `${name} must carry every semantic field`);
    checked.push(name);
  }
  assert.ok(checked.includes('DocxParagraph'));
  assert.ok(checked.includes('DocxComment'));
  assert.ok(checked.includes('DocxDescriptor'));
  assert.ok(checked.includes('DocxTransaction'));
  assert.ok(checked.includes('DocxRevision'));
  assert.ok(checked.length >= 25, `Only ${checked.length} contracts checked`);
});

test('every public core struct is typed in TypeScript or declared untyped', () => {
  const interfaces = new Set(parsed.statements.filter(ts.isInterfaceDeclaration).map((declaration) => alias[declaration.name.text] ?? declaration.name.text));
  const structs = Array.from(rust.matchAll(/^pub struct (\w+)/gm), (match) => match[1]);
  assert.deepEqual(structs.filter((name) => !interfaces.has(name) && !(name in untypedCoreStructs)), [], 'Declare these in src/types.ts or name them in untypedCoreStructs');
  assert.deepEqual(Object.keys(untypedCoreStructs).filter((name) => !structs.includes(name) || interfaces.has(name)), [], 'Remove these stale untypedCoreStructs entries');
});

// Unions a host branches on by value: each must equal the core enum's
// snake_case variants, so a renamed variant cannot silently stop matching.
const lockedUnions = ['DocxLimitationCode', 'DocxImagePlacementKind', 'DocxImageGeometryStatus', 'DocxHighlight', 'DocxVerticalAlign', 'DocxVerticalMerge', 'DocxRowPosition', 'DocxColumnPosition', 'DocxBreakKind', 'DocxSectionStart', 'DocxDocumentProperty'];

test('locked TypeScript unions carry exactly the core enum values', () => {
  for (const name of lockedUnions) {
    const declaration = parsed.statements.find((statement) => ts.isTypeAliasDeclaration(statement) && statement.name.text === name);
    assert.ok(declaration, `${name} must be declared in src/types.ts`);
    const values = Array.from(declaration.type.getText(parsed).matchAll(/'([^']+)'/g), (match) => match[1]).sort();
    const body = rust.match(new RegExp(`^pub enum ${name}\\s*\\{([\\s\\S]*?)\\n\\}`, 'm'))?.[1];
    assert.ok(body, `${name} has no core enum`);
    const variants = Array.from(body.matchAll(/^    (\w+),/gm), (match) => match[1].replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase()).sort();
    assert.ok(variants.length > 0, `parsed no variants from ${name}`);
    assert.deepEqual(values, variants, `${name} must carry every core value`);
  }
});

// Tagged unions whose `kind` tags must equal the core enum's struct variants.
const lockedKinds = { DocxTableAction: 9, DocxFieldSpec: 3 };

test('tagged kinds cannot drift from the core enums they mirror', () => {
  for (const [name, least] of Object.entries(lockedKinds)) {
    const declaration = parsed.statements.find((statement) => ts.isTypeAliasDeclaration(statement) && statement.name.text === name);
    const kinds = Array.from(declaration.getText(parsed).matchAll(/kind: '([^']+)'/g), (match) => match[1]).sort();
    const enumBody = rust.match(new RegExp(`pub enum ${name}\\s*\\{([\\s\\S]*?)\\n\\}`))[1];
    const core = Array.from(enumBody.matchAll(/^    (\w+)\s*\{/gm), (match) => match[1].replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase()).sort();
    assert.ok(core.length >= least, `parsed only ${core.length} ${name} kinds`);
    assert.deepEqual(kinds, core, `${name} must carry every core kind`);
  }
});

test('public editor operation names cannot drift from the core operation enum', () => {
  const declaration = parsed.statements.find((statement) => ts.isTypeAliasDeclaration(statement) && statement.name.text === 'DocxOperation');
  const names = Array.from(declaration.getText(parsed).matchAll(/op: '([^']+)'/g), (match) => match[1]).sort();
  const enumBody = rust.match(/pub enum DocxOperation\s*\{([\s\S]*?)\n\}/)[1];
  const core = Array.from(enumBody.matchAll(/^    (\w+)\s*\{/gm))
    // Native-only variants explicitly denied by Serde cannot be transported
    // by a JavaScript client and are deliberately absent from its vocabulary.
    .filter((match) => !enumBody.slice(0, match.index).trimEnd().endsWith('#[serde(skip_deserializing)]'))
    .map((match) => match[1].replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase()).sort();
  assert.deepEqual(names, core);
});
