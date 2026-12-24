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

// The JSON type a Rust field crosses the wire as, spelled as src/types.ts
// spells it. A Rust type this does not know fails the lock, never passes.
const numeric = /^(?:[ui](?:8|16|32|64|size)|f32|f64)$/;
const publicName = Object.fromEntries(Object.entries(alias).map(([name, core]) => [core, name]));
function jsonType(rustType) {
  const type = rustType.replace(/\s+/g, ' ').replace(/,\s*$/, '').trim().replace(/^(?:\w+::)+/, '');
  const generic = type.match(/^(Option|Vec|Box)<(.*)>$/);
  if (generic?.[1] === 'Option') return `${jsonType(generic[2])} | null`;
  if (generic?.[1] === 'Vec') return `${jsonType(generic[2])}[]`;
  if (generic?.[1] === 'Box') return jsonType(generic[2]);
  if (type === 'String') return 'string';
  if (type === 'bool') return 'boolean';
  if (numeric.test(type)) return 'number';
  assert.match(type, /^\w+$/, `teach this lock the Rust type \`${type}\``);
  return publicName[type] ?? type;
}
// Fields TypeScript deliberately types otherwise, and why.
const otherwiseTyped = {
  'DocxAnchor.kind': { type: "'docx'", why: 'the one tag a DOCX anchor carries' },
  'DocxParagraph.layout': { type: 'DocxParagraphLayout | null', why: 'the core leaves out a layout that sets nothing' },
  'DocxImageSpec.format': { type: "'png' | 'jpeg'", why: 'DocxImageFormat, written out' },
  'DocxOperation.resolve_change.action': { type: "'accept' | 'reject'", why: 'DocxReviewVerb, written out' },
  'DocxOperationOutcome.changes': { type: 'Record<string, unknown> | null', why: 'see DocxChangeSummary in untypedCoreStructs' },
  'DocxDescriptor.trackedChanges': { type: 'DocxTrackedChange[]', why: 'optional: a reader still opens an older core\'s reply' },
  'DocxDescriptor.reviewWarnings': { type: 'string[]', why: 'optional: a reader still opens an older core\'s reply' },
};
/** A TypeScript field must say what the core sends: the same value type, and
 *  `null` or `?` when, and only when, the core may leave it out. */
function assertFieldType(owner, member, rustType, hasDefault) {
  const field = member.name.getText(parsed);
  const actual = member.type.getText(parsed).replace(/\s+/g, ' ');
  const key = `${owner}.${field}`;
  if (key in otherwiseTyped) {
    assert.equal(actual, otherwiseTyped[key].type, `${key}: update its otherwiseTyped entry`);
    return;
  }
  const expected = jsonType(rustType);
  const without = (type) => type.replace(/ \| null$/, '');
  assert.equal(without(actual), without(expected), `${key} must be the core's ${rustType}`);
  const absent = actual.endsWith('| null') || Boolean(member.questionToken);
  if (expected.endsWith('| null')) assert.ok(absent, `${key}: the core's ${rustType} may be absent`);
  else assert.ok(!actual.endsWith('| null') && (!member.questionToken || hasDefault), `${key}: the core always holds a ${rustType}`);
}
/** Rust fields, as [name, type, attributes in front of it]. */
function rustFields(body, prefix) {
  const code = body.replace(/\/\/[^\n]*/g, '');
  return Array.from(code.matchAll(new RegExp(`((?:#\\[[^\\]]*\\]\\s*)*)${prefix}(\\w+):\\s*((?:[^,<]|<(?:[^<>]|<(?:[^<>]|<[^<>]*>)*>)*>)+)`, 'g')),
    (match) => [match[2], match[3].trim(), match[1]]);
}

test('public TypeScript fields stay aligned with retained-core semantic contracts', () => {
  const checked = [];
  let types = 0;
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
    const members = new Map(declaration.members.filter(ts.isPropertySignature).map((member) => [member.name.getText(parsed), member]));
    for (const [field, type, attributes] of rustFields(body, 'pub ')) {
      assertFieldType(name, members.get(camel(field)), type, attributes.includes('default'));
      types += 1;
    }
    checked.push(name);
  }
  assert.ok(checked.includes('DocxParagraph'));
  assert.ok(checked.includes('DocxComment'));
  assert.ok(checked.includes('DocxDescriptor'));
  assert.ok(checked.includes('DocxTransaction'));
  assert.ok(checked.includes('DocxRevision'));
  assert.ok(types >= 200, `Only ${types} field types checked`);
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

test('tagged payloads carry the core variant fields and their types', () => {
  let types = 0;
  for (const [name, tag] of [['DocxOperation', 'op'], ['DocxTableAction', 'kind'], ['DocxFieldSpec', 'kind']]) {
    const declaration = parsed.statements.find((statement) => ts.isTypeAliasDeclaration(statement) && statement.name.text === name);
    const enumBody = rust.match(new RegExp(`pub enum ${name}\\s*\\{([\\s\\S]*?)\\n\\}`))[1];
    for (const literal of declaration.type.types) {
      const members = new Map(literal.members.map((member) => [member.name.getText(parsed), member]));
      const value = members.get(tag).type.literal.text;
      members.delete(tag);
      const variant = camel(`_${value}`);
      // One line, or closed at the variant's own indentation.
      const body = enumBody.match(new RegExp(`^    ${variant}\\s*\\{([^\\n]*)\\}`, 'm'))?.[1]
        ?? enumBody.match(new RegExp(`^    ${variant}\\s*\\{([\\s\\S]*?)^    \\}`, 'm'))?.[1];
      assert.notEqual(body, undefined, `${name} ${value} has no core variant ${variant} with fields`);
      const fields = rustFields(body, '');
      assert.deepEqual([...members.keys()].sort(), fields.map(([field]) => camel(field)).sort(), `${name} ${value} must carry every core field`);
      for (const [field, type, attributes] of fields) {
        assertFieldType(`${name}.${value}`, members.get(camel(field)), type, attributes.includes('default'));
        types += 1;
      }
    }
  }
  assert.ok(types >= 80, `Only ${types} payload field types checked`);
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
