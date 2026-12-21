// The public TypeScript contract, locked to the Rust core it describes.
// Every core struct or enum that serde serializes (a "wire type") is either
// typed in src/types.ts or named below as untyped with the reason. A typed
// struct carries every field (and, in the edit vocabulary, the core's
// optionality); a typed enum carries every variant, its tag and its payload
// type's name; every `Wire*` shape in src/wire.ts carries its struct's serde
// names verbatim and in order. Field TYPES are not compared.
//
// The Rust parse fails closed: a struct, field, variant or serde rule it
// cannot read fails the lock ("teach this lock ...") instead of being
// skipped, and every `derive(Serialize)` must land on an item it read.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const parse = (file) => ts.createSourceFile(file, readFileSync(resolve(root, 'src', file), 'utf8'), ts.ScriptTarget.Latest, true);
const types = parse('types.ts');
const wire = parse('wire.ts');

/** Rust source with every comment removed (a whole-line comment with its
 *  line) and every string literal emptied unless it is a bare name such as
 *  "op" or "snake_case", so no comment, description or source snippet can
 *  hide, fake or split an item, attribute or field below. */
function code(text) {
  return text.replace(
    /\bb?r(#*)"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"|'(?:\\.|[^'\\])'|\/\*[\s\S]*?\*\/|^[ \t]*\/\/[^\n]*\n?|\/\/[^\n]*/gm,
    (match) => {
      if (match.startsWith("'")) return "'_'";
      if (match.startsWith('/*')) return ' ';
      // A whole-line comment goes with its newline; a trailing one leaves it.
      if (/^[ \t]*\/\//.test(match)) return '';
      return /^"[\w.-]*"$/.test(match) ? match : '""';
    },
  );
}

// Every core module, not a hand-kept list: a type in a module added later
// is locked the day it lands.
function rustSources(directory) {
  return readdirSync(directory, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name)).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return rustSources(path);
    return entry.name.endsWith('.rs') ? [code(readFileSync(path, 'utf8'))] : [];
  });
}
const rust = rustSources(resolve(root, 'crates/glasspdf-core/src'));

const camel = (value) => value.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase());
// serde's snake_case: an underscore before every capital but the first.
const snake = (value) => value.replace(/(?!^)[A-Z]/g, (capital) => `_${capital}`).toLowerCase();

/** Every struct and enum in the core, at any visibility or depth: the
 *  attribute block above it (up to a blank line or anything that is not an
 *  attribute), and its body when it is braced. */
const items = rust.flatMap((source) => {
  const lines = source.split('\n');
  return lines.flatMap((line, index) => {
    const head = line.match(/^(\s*)(?:pub(?:\([^)]*\))?\s+)?(struct|enum)\s+(\w+)/);
    if (!head) return [];
    const [, indent, kind, name] = head;
    let start = index;
    while (start > 0 && lines[start - 1].startsWith(indent) && /^(?:\s+\S|#\[|[)\]]+,?\s*$)/.test(lines[start - 1].slice(indent.length))) start -= 1;
    let body = null;
    if (/\{\s*$/.test(line)) {
      const end = lines.findIndex((closer, at) => at > index && closer.trimEnd() === `${indent}}`);
      assert.ok(end > index, `${name} never closes at its own indentation; teach this lock that layout`);
      body = lines.slice(index + 1, end).join('\n');
    }
    return [{ kind, name, attributes: lines.slice(start, index).join('\n'), body }];
  });
});

function coreItem(kind, name) {
  const found = items.filter((item) => item.kind === kind && item.name === name);
  assert.ok(found.length <= 1, `the core declares ${found.length} ${kind}s named ${name}; teach this lock which one crosses the wire`);
  return found[0];
}

const serializeDerives = (text) => (text.match(/\bderive\([^)]*\bSerialize\b/g) ?? []).length;

/** Split at the commas outside any bracket. */
function splitTop(text) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index += 1) {
    const character = text[index];
    if ('([{<'.includes(character)) depth += 1;
    else if (')]}'.includes(character) || (character === '>' && text[index - 1] !== '-')) depth -= 1;
    else if (character === ',' && depth === 0) {
      parts.push(text.slice(start, index));
      start = index + 1;
    }
  }
  parts.push(text.slice(start));
  return parts.map((part) => part.trim()).filter(Boolean);
}

/** The index of the bracket that closes the one at `open`. */
function closing(text, open) {
  let depth = 0;
  for (let index = open; index < text.length; index += 1) {
    if ('([{'.includes(text[index])) depth += 1;
    else if (')]}'.includes(text[index]) && --depth === 0) return index;
  }
  assert.fail(`unbalanced brackets in \`${text}\``);
}

/** A field or variant split from the `#[...]` attributes in front of it. */
function leadingAttributes(part) {
  const attributes = [];
  let rest = part;
  while (rest.startsWith('#[')) {
    const end = closing(rest, 1);
    attributes.push(rest.slice(0, end + 1));
    rest = rest.slice(end + 1).trim();
  }
  return { attributes: attributes.join('\n'), rest };
}

/** Every key of every `serde(...)` in some attributes, with its value:
 *  `#[serde(tag = "op", deny_unknown_fields)]` gives tag → 'op' and
 *  deny_unknown_fields → true. */
function serdeKeys(attributes) {
  const keys = new Map();
  for (const match of attributes.matchAll(/\bserde\(/g)) {
    const open = match.index + match[0].length - 1;
    for (const part of splitTop(attributes.slice(open + 1, closing(attributes, open)))) {
      const [key, value] = part.split('=').map((text) => text.trim());
      keys.set(key, value === undefined ? true : value.replace(/^"|"$/g, ''));
    }
  }
  return keys;
}

/** Refuse any serde rule outside `allowed`: each one this lock does not
 *  model (rename, skip, flatten, with, content, transparent...) could move
 *  a name on the wire while every comparison below stayed green. */
function assertSerde(keys, allowed, owner) {
  const unknown = [...keys.keys()].filter((key) => !allowed.includes(key));
  assert.deepEqual(unknown, [], `${owner} uses serde ${unknown.join(', ')}; teach this lock what that does to the wire`);
  if (keys.has('rename_all')) assert.equal(keys.get('rename_all'), 'snake_case', `${owner} renames to ${keys.get('rename_all')}; teach this lock that rule`);
}

/** Fields as serde writes them: name, type, and whether a reader may omit
 *  it (a `#[serde(default)]` or an `Option`). `alias` only widens what
 *  deserializes, so it is allowed; any other field rule fails. */
function fieldsOf(body, owner) {
  return splitTop(body).map((part) => {
    const { attributes, rest } = leadingAttributes(part);
    const field = rest.match(/^(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:\s*([\s\S]+)$/);
    assert.ok(field, `${owner} has a field this lock cannot read: \`${rest}\`; teach it that shape`);
    const serde = serdeKeys(attributes);
    assertSerde(serde, ['default', 'alias'], `${owner}.${field[1]}`);
    const type = field[2].replace(/\s+/g, ' ');
    return { name: field[1], type, optional: serde.has('default') || type.startsWith('Option<') };
  });
}

function structFields(name) {
  const item = coreItem('struct', name);
  assert.ok(item, `${name} has no core struct`);
  assert.ok(item.body !== null, `${name} is not a braced struct; teach this lock its shape`);
  assertSerde(serdeKeys(item.attributes), ['rename_all', 'deny_unknown_fields'], name);
  const fields = fieldsOf(item.body, name);
  assert.ok(fields.length > 0, `parsed no fields from ${name}`);
  return fields;
}

/** An enum as serde writes it: its tag (internally tagged), whether it is
 *  untagged, and its variants by wire name — a newtype variant's payload
 *  type (a `Box<T>` serializes as `T`), a struct variant's field names
 *  (and, in `types`, their Rust types), or neither for a unit variant. */
function enumShape(name) {
  const item = coreItem('enum', name);
  assert.ok(item && item.body !== null, `${name} has no core enum`);
  const serde = serdeKeys(item.attributes);
  // `expecting` only rewords a deserialize error; it moves no wire name.
  assertSerde(serde, ['tag', 'rename_all', 'deny_unknown_fields', 'untagged', 'expecting'], name);
  const wireName = serde.has('rename_all') ? snake : (value) => value;
  const variants = new Map();
  for (const part of splitTop(item.body)) {
    const { attributes, rest } = leadingAttributes(part);
    const variant = rest.match(/^(\w+)\s*(?:\(([\s\S]*)\)|\{([\s\S]*)\})?$/);
    assert.ok(variant, `${name} has a variant this lock cannot read: \`${rest}\`; teach it that shape`);
    const [, label, tuple, struct] = variant;
    assertSerde(serdeKeys(attributes), [], `${name}::${label}`);
    if (tuple !== undefined) {
      const payload = splitTop(tuple);
      assert.equal(payload.length, 1, `${name}::${label} has ${payload.length} payloads; teach this lock that shape`);
      variants.set(wireName(label), { payload: payload[0].replace(/^Box<([\s\S]+)>$/, '$1') });
    } else if (struct !== undefined) {
      const fields = fieldsOf(struct, `${name}::${label}`);
      variants.set(wireName(label), { fields: fields.map((field) => field.name), types: fields.map((field) => field.type) });
    }
    else variants.set(wireName(label), {});
  }
  assert.ok(variants.size > 0, `parsed no variants from ${name}`);
  return { tag: serde.get('tag'), untagged: serde.has('untagged'), variants };
}

// TypeScript names that differ from the core's.
const alias = {
  PdfAnnotationInfo: 'AnnotationInfo',
  PdfAnnotationKind: 'AnnotationKind',
  PdfFormFieldInfo: 'FormFieldInfo',
  PdfFormFieldKind: 'FormFieldKind',
};
const coreName = (name) => alias[name] ?? name;

// The edit vocabulary keeps the core's snake_case field names on both
// sides, because an agent writes the same ops; its fields compare
// verbatim, optional exactly where the core takes a default.
const editVocabulary = ['OverlayText', 'OverlayRect', 'StickyNoteOp', 'FreeTextOp', 'TextMarkupOp', 'SquareOp', 'LinkOp', 'AnnotationUpdate', 'WatermarkOp', 'StampImageOp', 'RedactOp', 'RedactArea'];

// Every typed core enum, and how its TypeScript union is compared. A core
// enum typed in src/types.ts must appear in one of these.
const literalUnions = [
  ['PdfAnnotationKind', 'AnnotationKind'],
  ['PdfFormFieldKind', 'FormFieldKind'],
  ['PdfVerificationStatus', 'PdfVerificationStatus'],
  ['PdfXfa', 'PdfXfa'],
  ['OverlayAlign', 'OverlayAlign'],
  ['WatermarkLayer', 'WatermarkLayer'],
  ['StraddlePolicy', 'StraddlePolicy'],
  ['RedactedKind', 'RedactedKind'],
];
const taggedUnions = [
  ['PdfOperation', 'PdfOperation', 'op'],
  ['OverlayOp', 'OverlayOp', 'kind'],
  ['AnnotationOp', 'AnnotationOp', 'kind'],
  ['PdfOperationOutcome', 'PdfOperationOutcome', 'op'],
  ['AnnotationVisibility', 'AnnotationVisibility', 'status'],
  ['PdfLinkTarget', 'PdfLinkTarget', 'kind', { field: camel }],
];
// Untagged enums of struct variants: each TypeScript member is an object
// type with exactly one variant's fields, verbatim (edit vocabulary).
const untaggedStructUnions = [['AnnotationRef', 'AnnotationRef']];
// PdfAnchor is an interface over the enum's one variant; FieldValue is
// untagged. Both are compared by hand in the unions test.
const handCheckedEnums = ['PdfAnchor', 'FieldValue'];
// How an untagged enum's primitive payloads appear in TypeScript.
const primitives = { bool: 'boolean', String: 'string', u32: 'number', 'Vec<String>': 'string[]' };

// Core wire types src/types.ts does not declare, and why. A new one must
// be typed there or named here.
const untypedCoreTypes = {
  TextCensus: 'no TypeScript host receives it: GlassWork reads it in Rust (export gates, inspect)',
  PdfOutline: 'no TypeScript host receives it: the reader shows no outline yet',
  PdfOutlineItem: 'part of PdfOutline',
  PdfMetadataInfo: 'no TypeScript host receives it: GlassWork reads /Info in Rust',
  PdfFontCensus: 'no TypeScript host receives it: GlassWork reads fonts in Rust',
  PdfFontUsage: 'part of PdfFontCensus',
  PdfStructure: 'no TypeScript host receives it: the structure tree is read in Rust',
  PdfStructElement: 'part of PdfStructure',
  PdfVerificationReport: 'verify_transaction is a Rust call; no host command returns its report',
  PdfVerificationCoverage: 'part of PdfVerificationReport',
  PdfEvent: 'PdfEditSession is Rust-only; no host command returns its events',
  PdfOperationKind: 'named only by PdfEvent',
  AssembleReport: "no TypeScript host receives it: GlassWork's merge reports it in Rust (pdf_export)",
  SplitReport: "no TypeScript host receives it: GlassWork's split reports it in Rust (pdf_export)",
  PageCopyCensus: 'part of AssembleReport and SplitReport',
  RenderGolden: 'cfg(test) only: the render-golden fixture file format, never on a host wire',
  PdfImageInfo: 'no TypeScript host receives it: GlassWork reads page images in Rust (inspect_pdf)',
};

/** Declarations of `export interface` and `export type` by name. */
function declarations(source) {
  const byName = new Map();
  for (const statement of source.statements) {
    if (ts.isInterfaceDeclaration(statement) || ts.isTypeAliasDeclaration(statement)) byName.set(statement.name.text, statement);
  }
  return byName;
}
const publicTypes = declarations(types);
const wireTypes = declarations(wire);

const memberName = (source, member) => member.name.getText(source);
const properties = (source, declaration) => declaration.members.filter(ts.isPropertySignature);

/** A tagged union's members by tag value: the payload type a member
 *  intersects, and the fields it declares besides the tag. */
function unionMembers(source, name, tag) {
  const declaration = declarations(source).get(name);
  assert.ok(declaration && ts.isTypeAliasDeclaration(declaration), `${name} must be a type alias`);
  const members = new Map();
  for (let member of ts.isUnionTypeNode(declaration.type) ? declaration.type.types : [declaration.type]) {
    while (ts.isParenthesizedTypeNode(member)) member = member.type;
    let value;
    let ref;
    const fields = [];
    for (const part of ts.isIntersectionTypeNode(member) ? member.types : [member]) {
      if (ts.isTypeReferenceNode(part)) ref = part.typeName.getText(source);
      else if (ts.isTypeLiteralNode(part)) {
        for (const property of part.members.filter(ts.isPropertySignature)) {
          if (memberName(source, property) === tag) value = property.type.literal.text;
          else fields.push(memberName(source, property));
        }
      } else assert.fail(`${name} has a member this lock cannot read: ${part.getText(source)}`);
    }
    assert.ok(value, `${name} has a member without its '${tag}' tag`);
    members.set(value, ref ? { ref } : { fields: fields.sort() });
  }
  return members;
}

/** Compare a TypeScript tagged union with the core enum, tag included.
 *  `payload` maps a core newtype payload to the TypeScript type that must
 *  carry it; `field` maps a core struct-variant field to its TypeScript
 *  name. */
function assertUnionMatchesEnum(source, name, core, tag, { payload = (ref) => ref, field = (value) => value } = {}) {
  const shape = enumShape(core);
  assert.equal(shape.tag, tag, `${core} is tagged by '${shape.tag}' on the wire, but ${name} by '${tag}'`);
  const expected = new Map();
  for (const [value, variant] of shape.variants) {
    expected.set(value, variant.payload ? { ref: payload(variant.payload) } : { fields: (variant.fields ?? []).map(field).sort() });
  }
  assert.deepEqual(unionMembers(source, name, tag), expected, `${name} must carry exactly the variants of the core's ${core}`);
}

test('public TypeScript fields stay aligned with the core structs they name', (t) => {
  const checked = [];
  for (const [name, declaration] of publicTypes) {
    if (!ts.isInterfaceDeclaration(declaration)) continue;
    const item = coreItem('struct', coreName(name));
    // PdfAnchor is the core enum's one variant, locked below.
    if (!item) {
      assert.equal(name, 'PdfAnchor', `${name} has no core struct: match one, or lock it the way PdfAnchor is`);
      continue;
    }
    const core = structFields(coreName(name));
    const members = properties(types, declaration);
    if (editVocabulary.includes(name)) {
      const typed = members.map((member) => ({ name: memberName(types, member), optional: Boolean(member.questionToken) }));
      const byName = (a, b) => a.name.localeCompare(b.name);
      const expected = core.map(({ name: field, optional }) => ({ name: field, optional }));
      assert.deepEqual(typed.sort(byName), expected.sort(byName), `${name} must carry the core's fields verbatim, optional exactly where it defaults`);
    } else {
      assert.deepEqual(members.map((member) => memberName(types, member)).sort(), core.map((field) => camel(field.name)).sort(), `${name} must carry every core field`);
    }
    checked.push(name);
  }
  for (const name of ['PdfTransaction', 'PdfEditReceipt', 'PdfVerificationSummary', 'PdfCapabilities', 'PdfLimits', 'PdfAccessPermissions']) {
    assert.ok(checked.includes(name), `${name} was not checked`);
  }
  assert.ok(checked.length >= 25, `Only ${checked.length} contracts checked`);
  assert.deepEqual(editVocabulary.filter((name) => !checked.includes(name)), [], 'every edit-vocabulary type must be checked');
  t.diagnostic(`${checked.length} public contracts checked: ${checked.join(', ')}`);
});

test('every core wire type is typed in TypeScript or declared untyped', (t) => {
  // A derive the item scan did not attach to a struct or enum would be a
  // wire type this lock never sees.
  const wireItems = items.filter((item) => serializeDerives(item.attributes) > 0);
  const derives = rust.reduce((sum, source) => sum + serializeDerives(source), 0);
  assert.equal(wireItems.reduce((sum, item) => sum + serializeDerives(item.attributes), 0), derives, 'a derive(Serialize) sits where this lock did not read a struct or enum; teach it that shape');
  assert.ok(!rust.some((source) => /\bimpl\b[^{;]*\bSerialize\s+for\b/.test(source)), 'a hand-written Serialize impl is a wire type this lock cannot see; teach it that');
  const wireTypeNames = wireItems.map((item) => item.name);
  assert.deepEqual(wireTypeNames.filter((name, index) => wireTypeNames.indexOf(name) !== index), [], 'two core wire types share a name; teach this lock which is which');
  assert.ok(wireTypeNames.length >= 40, `found only ${wireTypeNames.length} core wire types; the glob or the derive parse broke`);

  const typed = new Map([...publicTypes].map(([name, declaration]) => [coreName(name), declaration]));
  assert.deepEqual(wireTypeNames.filter((name) => !typed.has(name) && !(name in untypedCoreTypes)), [], 'Type these in src/types.ts or name them in untypedCoreTypes');
  assert.deepEqual(Object.keys(untypedCoreTypes).filter((name) => !wireTypeNames.includes(name) || typed.has(name)), [], 'Remove these stale untypedCoreTypes entries');
  // Each typed wire type must reach a comparison, not just match by name:
  // a struct as an interface (fields), an enum through one of the union
  // tables (variants, tag and payloads).
  const unionChecked = [...literalUnions.map(([, core]) => core), ...taggedUnions.map(([, core]) => core), ...untaggedStructUnions.map(([, core]) => core), ...handCheckedEnums];
  for (const item of wireItems.filter((wireItem) => typed.has(wireItem.name))) {
    if (item.kind === 'struct') assert.ok(ts.isInterfaceDeclaration(typed.get(item.name)), `${item.name} is typed as an alias, so no field is compared; make it an interface`);
    else assert.ok(unionChecked.includes(item.name), `${item.name} is typed but no union table compares it`);
  }
  // No TypeScript union for PdfErrorKind: the core does not serialize it,
  // and hosts report failures in their own shape. If it starts crossing a
  // wire, it is a core wire type and the check above asks for it.
  assert.ok(coreItem('enum', 'PdfErrorKind'), 'PdfErrorKind moved; update this note');
  assert.ok(!wireTypeNames.includes('PdfErrorKind'));
  t.diagnostic(`${wireTypeNames.length} core wire types (${derives} derives), ${Object.keys(untypedCoreTypes).length} declared untyped`);
});

test('unions carry exactly the core enum values, tags and payloads', () => {
  for (const [name, core] of literalUnions) {
    const declaration = publicTypes.get(name);
    assert.ok(declaration && ts.isTypeAliasDeclaration(declaration), `${name} must be a type alias`);
    const shape = enumShape(core);
    assert.ok(!shape.tag && !shape.untagged, `${core} is tagged or untagged; ${name} cannot be a union of strings`);
    assert.deepEqual([...shape.variants].filter(([, variant]) => Object.keys(variant).length > 0).map(([value]) => value), [], `${core} has variants with data; ${name} cannot be a union of strings`);
    const values = Array.from(declaration.type.getText(types).matchAll(/'([^']+)'/g), (match) => match[1]).sort();
    assert.deepEqual(values, [...shape.variants.keys()].sort(), `${name} must carry every core value`);
  }
  for (const [name, core, tag, options] of taggedUnions) assertUnionMatchesEnum(types, name, core, tag, options);
  assertUnionMatchesEnum(wire, 'WirePdfOperationOutcome', 'PdfOperationOutcome', 'op', { payload: (ref) => `Wire${ref}` });
  assertUnionMatchesEnum(wire, 'WirePdfLinkTarget', 'PdfLinkTarget', 'kind');

  for (const [name, core] of untaggedStructUnions) {
    const shape = enumShape(core);
    assert.ok(shape.untagged && !shape.tag, `${core} is no longer untagged; move ${name} to the table that fits`);
    const expected = [...shape.variants].map(([label, variant]) => {
      assert.ok(variant.fields, `${core}::${label} is not a struct variant; teach this lock its shape`);
      return [...variant.fields].sort().join(',');
    });
    const declaration = publicTypes.get(name);
    assert.ok(declaration && ts.isTypeAliasDeclaration(declaration), `${name} must be a type alias`);
    const members = (ts.isUnionTypeNode(declaration.type) ? declaration.type.types : [declaration.type]).map((member) => {
      assert.ok(ts.isTypeLiteralNode(member), `${name} has a member this lock cannot read: ${member.getText(types)}`);
      return member.members.filter(ts.isPropertySignature).map((property) => {
        assert.ok(!property.questionToken, `${name}: a variant field of ${core} is required`);
        return memberName(types, property);
      }).sort().join(',');
    });
    assert.deepEqual(members.sort(), expected.sort(), `${name} must carry exactly the variants of the core's ${core}, field for field`);
  }

  const anchor = enumShape('PdfAnchor');
  assert.equal(anchor.tag, 'kind', 'PdfAnchor changed its tag; the TypeScript anchor still says kind');
  assert.deepEqual([...anchor.variants.keys()], ['pdf'], 'PdfAnchor gained a variant; type it');
  for (const [source, name, field] of [[types, 'PdfAnchor', camel], [wire, 'WirePdfAnchor', (value) => value]]) {
    const members = properties(source, declarations(source).get(name)).map((member) => memberName(source, member));
    assert.equal(members[0], 'kind');
    assert.deepEqual(members.slice(1), anchor.variants.get('pdf').fields.map(field), `${name} must carry PdfAnchor::Pdf's fields`);
  }

  // A primitive payload by its TypeScript type; a struct variant as an
  // object type with exactly its fields, verbatim (edit vocabulary), each
  // of its field's TypeScript type.
  const fieldValue = enumShape('FieldValue');
  assert.ok(fieldValue.untagged, 'FieldValue is no longer untagged; type it as a tagged union');
  const typeOf = (label, rust) => {
    assert.ok(rust in primitives, `FieldValue::${label} carries ${rust}; teach this lock its TypeScript type`);
    return primitives[rust];
  };
  const expected = [...fieldValue.variants].map(([label, variant]) => {
    if (variant.fields) return `{${variant.fields.map((field, index) => `${field}:${typeOf(label, variant.types[index])}`).join(',')}}`;
    return typeOf(label, variant.payload);
  });
  const declaration = publicTypes.get('FieldValue');
  const members = ts.isUnionTypeNode(declaration.type) ? declaration.type.types : [declaration.type];
  const shown = members.map((member) =>
    ts.isTypeLiteralNode(member)
      ? `{${member.members.map((property) => `${memberName(types, property)}:${property.type.getText(types)}`).join(',')}}`
      : member.getText(types),
  );
  assert.deepEqual(shown.sort(), expected.sort(), 'FieldValue must carry exactly the core payloads and variant fields');
});

test('wire shapes carry each core struct\'s serde names verbatim and in order', (t) => {
  const checked = [];
  for (const [name, declaration] of wireTypes) {
    if (!ts.isInterfaceDeclaration(declaration) || name === 'WirePdfAnchor') continue;
    const core = coreName(name.replace(/^Wire/, ''));
    assert.ok(coreItem('struct', core), `${name} names no core struct`);
    const fields = properties(wire, declaration).map((member) => memberName(wire, member));
    assert.deepEqual(fields, structFields(core).map((field) => field.name), `${name} differs from the core's ${core} on the wire`);
    checked.push(name);
  }
  assert.ok(checked.length >= 20, `Only ${checked.length} wire shapes checked`);
  t.diagnostic(`${checked.length} wire shapes checked`);
});

test('the package imports nothing outside itself', () => {
  for (const source of [types, wire]) {
    for (const statement of source.statements) {
      if (!ts.isImportDeclaration(statement) && !ts.isExportDeclaration(statement)) continue;
      const specifier = statement.moduleSpecifier?.text;
      if (specifier === undefined) continue;
      assert.match(specifier, /^\.\/[\w-]+\.js$/, `${source.fileName} imports ${specifier}: the public contract must not reach a host`);
    }
    assert.doesNotMatch(source.text, /@tauri-apps|apps\/desktop|\binvoke\(/, `${source.fileName} names a host`);
  }
});
