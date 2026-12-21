import { useState, type ReactNode } from 'react';
import {
  AlignCenter, AlignJustify, AlignLeft, AlignRight, Baseline, Braces, BetweenHorizontalEnd, BetweenHorizontalStart, BetweenVerticalEnd, BetweenVerticalStart, Bold, Check, ChevronDown, ChevronLeft, ChevronRight, CircleX,
  Eye, FileDigit, Highlighter, Image as ImageIcon, ImageUp, ImageUpscale, IndentDecrease, IndentIncrease, Italic, Link2, List, ListOrdered, Loader2,
  Pilcrow, RectangleHorizontal, Redo2, Replace, Rows3, Ruler, Scaling, SeparatorHorizontal, Strikethrough, Subscript, Superscript, TableCellsMerge, TableCellsSplit, Trash2, Underline, Undo2, UnfoldVertical, X,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import type {
  DocxAlignment, DocxBreakKind, DocxDocumentProperty, DocxFieldSpec, DocxHighlight, DocxImageAxisPosition, DocxImagePlacement, DocxListKind, DocxNoteKind, DocxPageSetup, DocxParagraphFormat, DocxParagraphStyle,
  DocxColumnPosition, DocxRowPosition, DocxRunFormat, DocxTableAction, DocxVerticalAlign,
} from '@/lib/ipc/glassDocx';
import { DATE_FIELD_FORMATS, formatWordDate } from '@/lib/docxDateField';
import { pictureFormatRequest, pictureInches, type DocxPictureFormat, type PictureFormatFields } from '@/lib/docxPicture';
import { cn } from '@/lib/utils';
import { WorkbenchRibbonButton } from './WorkbenchRibbon';

/**
 * The document ribbon's Word-shaped controls. Each one only DESCRIBES an
 * edit — a format, a list kind, a page setup — and hands it to the reader,
 * which compiles it to the same retained operation an agent would send.
 * A disabled control always says why, in its tooltip.
 */
export type DocxRunFormatKey = 'bold' | 'italic' | 'underline' | 'strike';

/** What the selection shows now, so a toggle reads pressed or not. */
export type DocxRunFormatState = Record<DocxRunFormatKey, boolean>;

/** The selection's shared DIRECT values; `null` where the runs differ or
 *  set none (a size from the style, a theme font or colour), so a control
 *  shows blank rather than a value it cannot read. */
export interface DocxRunFaceState {
  fontFamily: string | null;
  fontSizeHalfPoints: number | null;
  color: string | null;
  highlight: DocxHighlight | null;
  verticalAlign: DocxVerticalAlign | null;
}

const RUN_FORMATS: { key: DocxRunFormatKey; label: string; shortcut: string; icon: ReactNode }[] = [
  { key: 'bold', label: 'Bold', shortcut: 'B', icon: <Bold className="h-4 w-4" /> },
  { key: 'italic', label: 'Italic', shortcut: 'I', icon: <Italic className="h-4 w-4" /> },
  { key: 'underline', label: 'Underline', shortcut: 'U', icon: <Underline className="h-4 w-4" /> },
  { key: 'strike', label: 'Strikethrough', shortcut: '', icon: <Strikethrough className="h-4 w-4" /> },
];

const modifier = typeof navigator !== 'undefined' && /mac/i.test(navigator.platform) ? '⌘' : 'Ctrl+';

/** Offered after the document's own fonts, as Word lists recent ones. */
const COMMON_FONTS = ['Arial', 'Calibri', 'Cambria', 'Courier New', 'Georgia', 'Helvetica', 'Times New Roman', 'Verdana'];
/** Word's font size list, in points. */
const FONT_SIZES = [8, 9, 10, 10.5, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72];
/** Word's Standard Colors row. */
const TEXT_COLORS: { value: string; name: string }[] = [
  { value: 'C00000', name: 'Dark Red' }, { value: 'FF0000', name: 'Red' }, { value: 'FFC000', name: 'Orange' },
  { value: 'FFFF00', name: 'Yellow' }, { value: '92D050', name: 'Light Green' }, { value: '00B050', name: 'Green' },
  { value: '00B0F0', name: 'Light Blue' }, { value: '0070C0', name: 'Blue' }, { value: '002060', name: 'Dark Blue' },
  { value: '7030A0', name: 'Purple' },
];
/** Word's highlighter palette, by Word's names; `swatch` is how it paints. */
const HIGHLIGHTS: { value: DocxHighlight; name: string; swatch: string }[] = [
  { value: 'yellow', name: 'Yellow', swatch: '#FFFF00' }, { value: 'green', name: 'Bright Green', swatch: '#00FF00' },
  { value: 'cyan', name: 'Turquoise', swatch: '#00FFFF' }, { value: 'magenta', name: 'Pink', swatch: '#FF00FF' },
  { value: 'blue', name: 'Blue', swatch: '#0000FF' }, { value: 'red', name: 'Red', swatch: '#FF0000' },
  { value: 'dark_blue', name: 'Dark Blue', swatch: '#000080' }, { value: 'dark_cyan', name: 'Teal', swatch: '#008080' },
  { value: 'dark_green', name: 'Green', swatch: '#008000' }, { value: 'dark_magenta', name: 'Violet', swatch: '#800080' },
  { value: 'dark_red', name: 'Dark Red', swatch: '#800000' }, { value: 'dark_yellow', name: 'Dark Yellow', swatch: '#808000' },
  { value: 'dark_gray', name: 'Gray 50%', swatch: '#808080' }, { value: 'light_gray', name: 'Gray 25%', swatch: '#C0C0C0' },
  { value: 'black', name: 'Black', swatch: '#000000' },
];

const FIELD = 'flex h-8 shrink-0 items-center justify-between gap-1 rounded border border-border bg-background px-2 text-xs text-foreground hover:bg-background-hover disabled:cursor-not-allowed disabled:opacity-40';
const SWATCH_TRIGGER = 'flex h-11 w-8 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md text-foreground-secondary hover:bg-background-hover hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-40';

const points = (halfPoints: number) => `${halfPoints / 2}`;

/** A dropdown whose trigger never takes focus on press, so the document
 *  selection it formats survives the click. */
function FontMenu({ label, value, blocker, testId, triggerClassName, children }: {
  label: string;
  /** What the trigger shows; blank when the selection has no one value. */
  value: ReactNode;
  blocker: string | null;
  testId: string;
  triggerClassName: string;
  children: ReactNode;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" disabled={Boolean(blocker)} title={blocker ?? label} aria-label={label}
          data-testid={testId} onMouseDown={(event) => event.preventDefault()} className={triggerClassName}>
          {value}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" onCloseAutoFocus={(event) => event.preventDefault()}>{children}</DropdownMenuContent>
    </DropdownMenu>
  );
}

export function DocxFontControls({ format, face, fonts, blocker, onToggle, onFormat }: {
  format: DocxRunFormatState;
  face: DocxRunFaceState;
  /** The document's font table, offered first. */
  fonts: string[];
  blocker: string | null;
  onToggle: (key: DocxRunFormatKey) => void;
  onFormat: (format: DocxRunFormat, summary: string) => void;
}) {
  const others = COMMON_FONTS.filter((font) => !fonts.includes(font));
  const fontItem = (font: string) => (
    <DropdownMenuItem key={font} data-testid={`glass-docx-font-${font}`} onSelect={() => onFormat({ fontFamily: font }, `Set the font to ${font}`)}
      className="flex items-center justify-between gap-2 text-xs">
      <span className="truncate">{font}</span>
      {font === face.fontFamily && <Check className="h-3 w-3 shrink-0 text-primary" />}
    </DropdownMenuItem>
  );
  const position = (value: 'superscript' | 'subscript') => {
    const on = face.verticalAlign === value;
    onFormat({ verticalAlign: on ? 'baseline' : value }, on ? `Removed ${value}` : `Applied ${value}`);
  };
  const colorName = TEXT_COLORS.find((color) => color.value === face.color)?.name;
  const highlight = HIGHLIGHTS.find((entry) => entry.value === face.highlight);
  return (<>
    <FontMenu label={face.fontFamily ? `Font: ${face.fontFamily}` : 'Font'} blocker={blocker} testId="glass-docx-font" triggerClassName={cn(FIELD, 'w-32')}
      value={<><span className="truncate">{face.fontFamily ?? ''}</span><ChevronDown className="h-3 w-3 shrink-0 text-muted-foreground" /></>}>
      <div className="max-h-80 w-56 overflow-y-auto">
        {fonts.length > 0 && <DropdownMenuLabel className="text-[11px]">Document fonts</DropdownMenuLabel>}
        {fonts.map(fontItem)}
        {others.length > 0 && <DropdownMenuLabel className="text-[11px]">Common fonts</DropdownMenuLabel>}
        {others.map(fontItem)}
      </div>
    </FontMenu>
    <FontMenu label={face.fontSizeHalfPoints ? `Font size: ${points(face.fontSizeHalfPoints)}` : 'Font size'} blocker={blocker} testId="glass-docx-font-size" triggerClassName={cn(FIELD, 'mr-1 w-14')}
      value={<><span>{face.fontSizeHalfPoints ? points(face.fontSizeHalfPoints) : ''}</span><ChevronDown className="h-3 w-3 shrink-0 text-muted-foreground" /></>}>
      <div className="max-h-80 w-20 overflow-y-auto">
        {FONT_SIZES.map((size) => (
          <DropdownMenuItem key={size} data-testid={`glass-docx-font-size-${size}`}
            onSelect={() => onFormat({ fontSizeHalfPoints: size * 2 }, `Set the size to ${size} pt`)}
            className="flex items-center justify-between gap-2 text-xs">
            {size}{size * 2 === face.fontSizeHalfPoints && <Check className="h-3 w-3 shrink-0 text-primary" />}
          </DropdownMenuItem>
        ))}
      </div>
    </FontMenu>
    {RUN_FORMATS.map(({ key, label, shortcut, icon }) => (
      <WorkbenchRibbonButton key={key} compact icon={icon} label={label} pressed={format[key]}
        disabled={Boolean(blocker)} testId={`glass-docx-format-${key}`}
        title={blocker ?? (shortcut ? `${label} (${modifier}${shortcut})` : label)} onClick={() => onToggle(key)} />
    ))}
    <WorkbenchRibbonButton compact icon={<Subscript className="h-4 w-4" />} label="Subscript" pressed={face.verticalAlign === 'subscript'}
      disabled={Boolean(blocker)} title={blocker ?? 'Subscript'} testId="glass-docx-format-subscript" onClick={() => position('subscript')} />
    <WorkbenchRibbonButton compact icon={<Superscript className="h-4 w-4" />} label="Superscript" pressed={face.verticalAlign === 'superscript'}
      disabled={Boolean(blocker)} title={blocker ?? 'Superscript'} testId="glass-docx-format-superscript" onClick={() => position('superscript')} />
    <FontMenu label={highlight ? `Text highlight color: ${highlight.name}` : 'Text highlight color'} blocker={blocker}
      testId="glass-docx-highlight" triggerClassName={SWATCH_TRIGGER}
      value={<><Highlighter className="h-4 w-4" /><span className="h-1 w-4 rounded-sm border border-border" style={{ background: highlight?.swatch ?? 'transparent' }} /></>}>
      <div className="grid w-40 grid-cols-5 gap-1 p-1">
        {HIGHLIGHTS.map((entry) => (
          <DropdownMenuItem key={entry.value} aria-label={entry.name} title={entry.name} data-testid={`glass-docx-highlight-${entry.value}`}
            onSelect={() => onFormat({ highlight: entry.value }, `Highlighted ${entry.name.toLowerCase()}`)}
            className={cn('h-6 w-6 justify-center rounded-sm border border-border p-0', entry.value === face.highlight && 'ring-1 ring-primary')}
            style={{ background: entry.swatch }} />
        ))}
      </div>
      <DropdownMenuItem data-testid="glass-docx-highlight-none" className="text-xs"
        onSelect={() => onFormat({ highlight: 'none' }, 'Removed the highlight')}>No color</DropdownMenuItem>
    </FontMenu>
    <FontMenu label={colorName ? `Font color: ${colorName}` : 'Font color'} blocker={blocker}
      testId="glass-docx-font-color" triggerClassName={SWATCH_TRIGGER}
      value={<><Baseline className="h-4 w-4" /><span className="h-1 w-4 rounded-sm border border-border" style={{ background: face.color && face.color !== 'auto' ? `#${face.color}` : 'transparent' }} /></>}>
      <DropdownMenuItem data-testid="glass-docx-font-color-auto" className="text-xs"
        onSelect={() => onFormat({ color: 'auto' }, 'Set the font color to Automatic')}>Automatic</DropdownMenuItem>
      <DropdownMenuLabel className="text-[11px]">Standard colors</DropdownMenuLabel>
      <div className="grid w-40 grid-cols-5 gap-1 p-1">
        {TEXT_COLORS.map((color) => (
          <DropdownMenuItem key={color.value} aria-label={color.name} title={color.name} data-testid={`glass-docx-font-color-${color.value}`}
            onSelect={() => onFormat({ color: color.value }, `Set the font color to ${color.name.toLowerCase()}`)}
            className={cn('h-6 w-6 justify-center rounded-sm border border-border p-0', color.value === face.color && 'ring-1 ring-primary')}
            style={{ background: `#${color.value}` }} />
        ))}
      </div>
    </FontMenu>
  </>);
}

const ALIGNMENTS: { value: DocxAlignment; label: string; icon: ReactNode }[] = [
  { value: 'left', label: 'Align left', icon: <AlignLeft className="h-4 w-4" /> },
  { value: 'center', label: 'Center', icon: <AlignCenter className="h-4 w-4" /> },
  { value: 'right', label: 'Align right', icon: <AlignRight className="h-4 w-4" /> },
  { value: 'justify', label: 'Justify', icon: <AlignJustify className="h-4 w-4" /> },
];

/** Word's Line and Paragraph Spacing menu, in hundredths of a line. */
const LINE_SPACINGS = [100, 115, 150, 200, 250, 300];
const lines = (linesX100: number) => (linesX100 / 100).toFixed(linesX100 % 100 === 0 ? 1 : 2).replace(/(\.\d)0$/, '$1');

export function DocxParagraphControls({ alignment, list, lineSpacing, blocker, increaseBlocker, decreaseBlocker, onAlign, onList, onIndent, onLineSpacing }: {
  /** `null` when the paragraphs disagree, or the style decides. */
  alignment: DocxAlignment | null;
  list: DocxListKind | null;
  /** The paragraphs' shared multiple line spacing, in hundredths; `null`
   *  when they differ, set none of their own, or set an exact height. */
  lineSpacing: number | null;
  blocker: string | null;
  /** Why an indent step cannot run, beyond `blocker`. */
  increaseBlocker: string | null;
  decreaseBlocker: string | null;
  onAlign: (alignment: DocxAlignment) => void;
  onList: (kind: DocxListKind) => void;
  /** Step the left indent to the next or previous half inch. */
  onIndent: (direction: 1 | -1) => void;
  onLineSpacing: (linesX100: number) => void;
}) {
  const decrease = blocker ?? decreaseBlocker;
  const increase = blocker ?? increaseBlocker;
  const fromOwn = 'moves a list item a level, and steps any other paragraph\u2019s own left indent, not one its style gives';
  return (<>
    <WorkbenchRibbonButton compact icon={<List className="h-4 w-4" />} label="Bullets" pressed={list === 'bullet'}
      disabled={Boolean(blocker)} title={blocker ?? 'Bullets'} testId="glass-docx-list-bullet"
      onClick={() => onList(list === 'bullet' ? 'none' : 'bullet')} />
    <WorkbenchRibbonButton compact icon={<ListOrdered className="h-4 w-4" />} label="Numbering" pressed={list === 'numbered'}
      disabled={Boolean(blocker)} title={blocker ?? 'Numbering'} testId="glass-docx-list-numbered"
      onClick={() => onList(list === 'numbered' ? 'none' : 'numbered')} />
    <WorkbenchRibbonButton compact icon={<IndentDecrease className="h-4 w-4" />} label="Decrease Indent"
      disabled={Boolean(decrease)} title={decrease ?? `Decrease Indent: ${fromOwn}`} testId="glass-docx-indent-decrease" onClick={() => onIndent(-1)} />
    <WorkbenchRibbonButton compact icon={<IndentIncrease className="h-4 w-4" />} label="Increase Indent"
      disabled={Boolean(increase)} title={increase ?? `Increase Indent: ${fromOwn}`} testId="glass-docx-indent-increase" onClick={() => onIndent(1)} />
    <span className="mx-1 h-6 w-px bg-border" />
    {ALIGNMENTS.map(({ value, label, icon }) => (
      <WorkbenchRibbonButton key={value} compact icon={icon} label={label} pressed={alignment === value}
        disabled={Boolean(blocker)} title={blocker ?? label} testId={`glass-docx-align-${value}`} onClick={() => onAlign(value)} />
    ))}
    <FontMenu label={lineSpacing ? `Line spacing: ${lines(lineSpacing)}` : 'Line spacing'} blocker={blocker} testId="glass-docx-line-spacing"
      triggerClassName={SWATCH_TRIGGER} value={<><UnfoldVertical className="h-4 w-4" /><ChevronDown className="h-2.5 w-2.5" /></>}>
      {LINE_SPACINGS.map((value) => (
        <DropdownMenuItem key={value} data-testid={`glass-docx-line-spacing-${value}`}
          onSelect={() => onLineSpacing(value)} className="flex w-24 items-center justify-between gap-2 text-xs">
          {lines(value)}{value === lineSpacing && <Check className="h-3 w-3 shrink-0 text-primary" />}
        </DropdownMenuItem>
      ))}
    </FontMenu>
  </>);
}

/** The layout the selected paragraphs share, as their own properties set
 *  it; `null` where they differ or set none. */
export interface DocxParagraphLayoutState {
  leftTwips: number | null;
  rightTwips: number | null;
  firstLineTwips: number | null;
  beforeTwips: number | null;
  afterTwips: number | null;
  keepWithNext: boolean | null;
  keepLines: boolean | null;
  pageBreakBefore: boolean | null;
}

const TWIPS_PER_INCH = 1440;
const TWIPS_PER_POINT = 20;
/** Word's largest indent and spacing, 22 inches, in both units. */
const MAX_INCHES = 22;
const MAX_POINTS = 1584;
const shown = (twips: number | null, per: number) => (twips == null ? '' : String(Math.round((twips / per) * 100) / 100));

type Special = 'none' | 'first_line' | 'hanging';
/** Why a field or box opens blank or mixed. */
const NOT_SHARED = 'The selected paragraphs do not share a value of their own here, or take it from their style';

/** Word's Paragraph dialog, in brief: indents in inches, spacing in points,
 *  and the line and page break settings. A field left as it opened is not
 *  sent, so Apply changes only what the user changed; a blank field or a
 *  mixed box is a value the paragraphs do not share or do not set
 *  themselves. */
export function DocxParagraphLayoutControl({ open, onOpenChange, blocker, layout, applying, onSubmit }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  layout: DocxParagraphLayoutState;
  applying: boolean;
  onSubmit: (format: DocxParagraphFormat) => Promise<boolean>;
}) {
  return (
    <RibbonPopover icon={<Pilcrow className="h-4 w-4" />} label="Paragraph" ariaLabel="Paragraph settings" blocker={blocker}
      testId="glass-docx-paragraph-settings" open={open} onOpenChange={onOpenChange} width="w-72">
      {/* Remounted per opening, so the form starts from the selection's values. */}
      {open && <ParagraphLayoutForm layout={layout} applying={applying} onCancel={() => onOpenChange(false)}
        onSubmit={async (format) => { if (await onSubmit(format)) onOpenChange(false); }} />}
    </RibbonPopover>
  );
}

function ParagraphLayoutForm({ layout, applying, onCancel, onSubmit }: {
  layout: DocxParagraphLayoutState;
  applying: boolean;
  onCancel: () => void;
  onSubmit: (format: DocxParagraphFormat) => Promise<void>;
}) {
  const initialSpecial: Special | '' = layout.firstLineTwips == null ? '' : layout.firstLineTwips < 0 ? 'hanging' : layout.firstLineTwips > 0 ? 'first_line' : 'none';
  const initial = {
    left: shown(layout.leftTwips, TWIPS_PER_INCH),
    right: shown(layout.rightTwips, TWIPS_PER_INCH),
    special: initialSpecial,
    by: shown(layout.firstLineTwips == null ? null : Math.abs(layout.firstLineTwips), TWIPS_PER_INCH),
    before: shown(layout.beforeTwips, TWIPS_PER_POINT),
    after: shown(layout.afterTwips, TWIPS_PER_POINT),
  };
  const [fields, setFields] = useState(initial);
  // A toggle the paragraphs do not share, or take from their style, opens
  // mixed; checking or unchecking it then always sends a value.
  const opened = { keepWithNext: layout.keepWithNext, keepLines: layout.keepLines, pageBreakBefore: layout.pageBreakBefore };
  const [toggles, setToggles] = useState<Record<keyof typeof opened, boolean | null>>(opened);
  const number = (text: string, min: number, max: number) => {
    const value = Number(text);
    return text.trim() !== '' && Number.isFinite(value) && value >= min && value <= max ? value : null;
  };
  const changed = (key: keyof typeof initial) => fields[key] !== initial[key] && fields[key] !== '';
  const invalid = (['left', 'right'] as const).some((key) => changed(key) && number(fields[key], -MAX_INCHES, MAX_INCHES) === null)
    || (fields.special !== 'none' && fields.special !== '' && (changed('by') || changed('special')) && number(fields.by, 0, MAX_INCHES) === null)
    || (['before', 'after'] as const).some((key) => changed(key) && number(fields[key], 0, MAX_POINTS) === null);
  const format = (): DocxParagraphFormat => {
    const twips = (text: string, per: number) => Math.round(Number(text) * per);
    const firstLine = (changed('special') || changed('by')) && fields.special !== ''
      ? (fields.special === 'none' ? 0 : twips(fields.by || '0', TWIPS_PER_INCH) * (fields.special === 'hanging' ? -1 : 1))
      : null;
    const indent = {
      leftTwips: changed('left') ? twips(fields.left, TWIPS_PER_INCH) : null,
      rightTwips: changed('right') ? twips(fields.right, TWIPS_PER_INCH) : null,
      firstLineTwips: firstLine,
    };
    const spacing = {
      beforeTwips: changed('before') ? twips(fields.before, TWIPS_PER_POINT) : null,
      afterTwips: changed('after') ? twips(fields.after, TWIPS_PER_POINT) : null,
    };
    const toggle = (key: keyof typeof toggles) => (toggles[key] !== opened[key] ? toggles[key] : null);
    return {
      indent: Object.values(indent).some((value) => value != null) ? indent : null,
      spacing: Object.values(spacing).some((value) => value != null) ? spacing : null,
      keepWithNext: toggle('keepWithNext'),
      keepLines: toggle('keepLines'),
      pageBreakBefore: toggle('pageBreakBefore'),
    };
  };
  const pending = format();
  const nothing = !Object.values(pending).some((value) => value != null);
  const field = (key: 'left' | 'right' | 'by' | 'before' | 'after', label: string, unit: string, step: number) => (
    <label className="flex items-center justify-between gap-2 text-xs">
      <span className="text-foreground-secondary">{label}</span>
      <span className="flex items-center gap-1">
        <Input type="number" step={step} aria-label={`${label} (${unit === '"' ? 'inches' : 'points'})`} value={fields[key]} disabled={applying}
          data-testid={`glass-docx-paragraph-${key}`} className="h-7 w-20 text-xs" placeholder="—" title={fields[key] === '' ? NOT_SHARED : undefined}
          onChange={(event) => setFields((current) => ({ ...current, [key]: event.target.value }))} />
        <span className="w-4 text-[11px] text-muted-foreground">{unit}</span>
      </span>
    </label>
  );
  const check = (key: keyof typeof toggles, label: string) => (
    <label className="flex items-center gap-2 text-xs" title={toggles[key] === null ? NOT_SHARED : undefined}>
      <input type="checkbox" className="accent-primary" data-testid={`glass-docx-paragraph-${key}`} disabled={applying}
        checked={toggles[key] === true} ref={(box) => { if (box) box.indeterminate = toggles[key] === null; }}
        onChange={(event) => setToggles((current) => ({ ...current, [key]: event.target.checked }))} />
      {label}
    </label>
  );
  return (<>
    <div className="text-xs font-semibold">Indentation</div>
    <div className="mt-1.5 space-y-1.5">
      {field('left', 'Left', '"', 0.1)}
      {field('right', 'Right', '"', 0.1)}
      <div className="flex items-center justify-between gap-2 text-xs">
        <span className="text-foreground-secondary">Special</span>
        <Select value={fields.special} disabled={applying}
          onValueChange={(value) => setFields((current) => ({ ...current, special: value as Special }))}>
          <SelectTrigger aria-label="Special indent" data-testid="glass-docx-paragraph-special" className="h-7 w-[6.5rem] px-2 text-xs"
            title={fields.special === '' ? NOT_SHARED : undefined}>
            <SelectValue placeholder="—" />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="none" className="text-xs">(none)</SelectItem>
            <SelectItem value="first_line" className="text-xs">First line</SelectItem>
            <SelectItem value="hanging" className="text-xs">Hanging</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {fields.special !== 'none' && fields.special !== '' && field('by', 'By', '"', 0.1)}
    </div>
    <div className="mt-3 text-xs font-semibold">Spacing</div>
    <div className="mt-1.5 space-y-1.5">
      {field('before', 'Before', 'pt', 6)}
      {field('after', 'After', 'pt', 6)}
    </div>
    <div className="mt-3 text-xs font-semibold">Line and page breaks</div>
    <div className="mt-1.5 space-y-1">
      {check('keepWithNext', 'Keep with next')}
      {check('keepLines', 'Keep lines together')}
      {check('pageBreakBefore', 'Page break before')}
    </div>
    <FormActions applying={applying} disabled={invalid || nothing} submitLabel="Apply" onCancel={onCancel} onSubmit={() => void onSubmit(pending)} />
  </>);
}

/** Word's own names are lower-case ("heading 1"); show them as it does. */
function styleLabel(style: DocxParagraphStyle): string {
  return style.name.replace(/\b\w/g, (letter) => letter.toUpperCase());
}

export function DocxStyleGallery({ styles, current, blocker, onSelect }: {
  styles: DocxParagraphStyle[];
  /** The caret paragraph's style id; `null` when several differ. */
  current: string | null;
  blocker: string | null;
  onSelect: (styleId: string) => void;
}) {
  // Word's gallery is the quick styles; a document that marks none shows all.
  const quick = styles.filter((style) => style.quick);
  const offered = quick.length ? quick : styles;
  const active = styles.find((style) => style.id === current);
  const unavailable = blocker ?? (offered.length ? null : 'This document defines no paragraph styles');
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" disabled={Boolean(unavailable)} title={unavailable ?? 'Paragraph style'} aria-label="Paragraph style"
          data-testid="glass-docx-style-gallery" onMouseDown={(event) => event.preventDefault()}
          className="flex h-8 w-40 shrink-0 items-center justify-between gap-2 rounded border border-border bg-background px-2 text-xs text-foreground hover:bg-background-hover disabled:cursor-not-allowed disabled:opacity-40">
          <span className="truncate">{active ? styleLabel(active) : current ?? 'Style'}</span>
          <ChevronDown className="h-3 w-3 shrink-0 text-muted-foreground" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-h-80 w-56 overflow-y-auto">
        {offered.map((style) => (
          <DropdownMenuItem key={style.id} data-testid={`glass-docx-style-${style.id}`} onSelect={() => onSelect(style.id)}
            className="flex items-center justify-between gap-2 text-xs">
            <span className={cn('truncate', /^heading|^title/i.test(style.name) && 'font-semibold')}>{styleLabel(style)}</span>
            {style.id === current && <Check className="h-3 w-3 shrink-0 text-primary" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

const TRIGGER = 'flex h-11 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md px-2 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-40';

/** A ribbon button opening a small form. The trigger never takes focus on
 *  press, so the document selection the form is ABOUT survives the click. */
function RibbonPopover({ icon, label, ariaLabel = label, blocker, testId, open, onOpenChange, width = 'w-80', children }: {
  icon: ReactNode;
  label: string;
  /** The accessible name, when the short visible label needs its object
   *  (Change → Change picture). */
  ariaLabel?: string;
  blocker: string | null;
  testId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  width?: string;
  children: ReactNode;
}) {
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <button type="button" aria-label={ariaLabel} title={blocker ?? ariaLabel} disabled={Boolean(blocker)} data-testid={testId}
          onMouseDown={(event) => event.preventDefault()} className={TRIGGER}>
          {icon}<span>{label}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className={cn(width, 'p-3')} data-testid={`${testId}-popover`}>{children}</PopoverContent>
    </Popover>
  );
}

function FormActions({ applying, disabled, submitLabel, onCancel, onSubmit }: {
  applying: boolean;
  disabled: boolean;
  submitLabel: string;
  onCancel: () => void;
  onSubmit: () => void;
}) {
  return (
    <div className="mt-3 flex justify-end gap-2">
      <Button variant="ghost" size="sm" className="h-7 text-xs" disabled={applying} onClick={onCancel}>Cancel</Button>
      <Button size="sm" className="h-7 text-xs" disabled={disabled || applying} onClick={onSubmit}>
        {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}{submitLabel}
      </Button>
    </div>
  );
}

export function DocxLinkControl({ open, onOpenChange, blocker, selectedText, applying, onSubmit }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  selectedText: string;
  applying: boolean;
  onSubmit: (url: string) => Promise<boolean>;
}) {
  const [url, setUrl] = useState('https://');
  const valid = /^(https?:\/\/|mailto:)\S+$/i.test(url.trim()) && !/^https?:\/\/$/i.test(url.trim());
  const submit = async () => {
    if (valid && await onSubmit(url)) {
      setUrl('https://');
      onOpenChange(false);
    }
  };
  return (
    <RibbonPopover icon={<Link2 className="h-4 w-4" />} label="Link" blocker={blocker} testId="glass-docx-insert-link" open={open} onOpenChange={onOpenChange}>
      <div className="text-xs font-semibold">Link selected text</div>
      <blockquote className="mt-1 truncate border-l-2 border-border pl-2 text-[11px] text-muted-foreground" title={selectedText}>{selectedText}</blockquote>
      <Input aria-label="Link address" autoFocus value={url} disabled={applying} className="mt-2 h-8 text-xs"
        placeholder="https://example.com" onChange={(event) => setUrl(event.target.value)}
        onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); void submit(); } }} />
      <p className="mt-1 text-[11px] text-muted-foreground">An https://, http:// or mailto: address.</p>
      <FormActions applying={applying} disabled={!valid} submitLabel="Add link" onCancel={() => onOpenChange(false)} onSubmit={() => void submit()} />
    </RibbonPopover>
  );
}

/** What Replace sends: the find text is the search box's. */
export interface DocxReplaceRequest {
  find: string;
  replace: string;
  matchCase: boolean;
  wholeWord: boolean;
}

/** Word's Replace. Replace changes every match in the search result's
 *  paragraph and moves on to the next; Replace All changes every match in
 *  the document body in one verified step. Enter is Replace, and only
 *  while a result is on show. */
export function DocxReplaceControl({ open, onOpenChange, blocker, resultBlocker, find, onFindChange, applying, onReplace }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  /** Why Replace (the result on show) is off, when Replace All is not. */
  resultBlocker: string | null;
  find: string;
  onFindChange: (find: string) => void;
  applying: boolean;
  onReplace: (request: DocxReplaceRequest, where: 'result' | 'all') => Promise<boolean>;
}) {
  const [replace, setReplace] = useState('');
  const [matchCase, setMatchCase] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const request = { find, replace, matchCase, wholeWord };
  const canReplaceResult = Boolean(find) && !applying && !resultBlocker;
  const option = (label: string, checked: boolean, set: (checked: boolean) => void, testId: string) => (
    <label className="flex items-center gap-1.5">
      <input type="checkbox" className="accent-primary" data-testid={testId} checked={checked} disabled={applying} onChange={(event) => set(event.target.checked)} />
      {label}
    </label>
  );
  return (
    <RibbonPopover icon={<Replace className="h-4 w-4" />} label="Replace" blocker={blocker} testId="glass-docx-replace" open={open} onOpenChange={onOpenChange}>
      <div className="grid grid-cols-[auto_1fr] items-center gap-x-2 gap-y-1.5 text-[11px]">
        <span className="text-muted-foreground">Find what</span>
        <Input aria-label="Find what" value={find} disabled={applying} className="h-7 text-xs" onChange={(event) => onFindChange(event.target.value)} />
        <span className="text-muted-foreground">Replace with</span>
        <Input aria-label="Replace with" autoFocus value={replace} disabled={applying} className="h-7 text-xs" data-testid="glass-docx-replace-with"
          onChange={(event) => setReplace(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== 'Enter') return;
            event.preventDefault();
            if (canReplaceResult) void onReplace(request, 'result');
          }} />
      </div>
      <div className="mt-2 flex gap-4 text-[11px]">
        {option('Match case', matchCase, setMatchCase, 'glass-docx-replace-match-case')}
        {option('Whole words only', wholeWord, setWholeWord, 'glass-docx-replace-whole-word')}
      </div>
      <p className="mt-1.5 text-[11px] text-muted-foreground">Headers, footers and notes are not searched; the replacement keeps the case you type.</p>
      <div className="mt-3 flex justify-end gap-2">
        <Button variant="ghost" size="sm" className="h-7 text-xs" disabled={applying} onClick={() => onOpenChange(false)}>Close</Button>
        <Button variant="secondary" size="sm" className="h-7 text-xs" data-testid="glass-docx-replace-one" disabled={!canReplaceResult}
          title={resultBlocker ?? "Replace every match in this result's paragraph, then find the next"} onClick={() => void onReplace(request, 'result')}>Replace</Button>
        <Button size="sm" className="h-7 text-xs" data-testid="glass-docx-replace-all" disabled={!find || applying}
          onClick={() => void onReplace(request, 'all')}>
          {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}Replace All
        </Button>
      </div>
    </RibbonPopover>
  );
}

export function DocxNoteControl({ kind, open, onOpenChange, blocker, applying, onSubmit }: {
  kind: DocxNoteKind;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  applying: boolean;
  onSubmit: (text: string) => Promise<boolean>;
}) {
  const [text, setText] = useState('');
  const label = kind === 'footnote' ? 'Footnote' : 'Endnote';
  const submit = async () => {
    if (text.trim() && await onSubmit(text)) {
      setText('');
      onOpenChange(false);
    }
  };
  return (
    <RibbonPopover icon={kind === 'footnote' ? <Superscript className="h-4 w-4" /> : <FileDigit className="h-4 w-4" />} label={label}
      blocker={blocker} testId={`glass-docx-insert-${kind}`} open={open} onOpenChange={onOpenChange}>
      <div className="text-xs font-semibold">Insert {label.toLowerCase()}</div>
      <p className="mt-1 text-[11px] text-muted-foreground">
        Its reference mark goes where the caret is. {kind === 'footnote' ? 'The note prints at the foot of that page.' : 'The note prints at the end of the document.'}
      </p>
      <Textarea aria-label={`${label} text`} autoFocus value={text} disabled={applying} className="mt-2 min-h-[72px] text-xs"
        placeholder="Source, or an aside" onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => { if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) { event.preventDefault(); void submit(); } }} />
      <FormActions applying={applying} disabled={!text.trim()} submitLabel={`Insert ${label.toLowerCase()}`} onCancel={() => onOpenChange(false)} onSubmit={() => void submit()} />
    </RibbonPopover>
  );
}

const FIELD_KINDS = [
  { value: 'date', label: 'Date' },
  { value: 'doc_property', label: 'Document property' },
  { value: 'ref', label: 'Cross-reference' },
] as const;

const DOCUMENT_PROPERTIES: { value: DocxDocumentProperty; label: string }[] = [
  { value: 'title', label: 'Title' }, { value: 'subject', label: 'Subject' }, { value: 'author', label: 'Author' },
  { value: 'keywords', label: 'Keywords' }, { value: 'comments', label: 'Comments' }, { value: 'category', label: 'Category' },
  { value: 'company', label: 'Company' }, { value: 'manager', label: 'Manager' },
];

/** Word's Insert > Field, in brief: a date, a document property or a
 *  cross-reference to a bookmark, at the caret. The date is today's in the
 *  chosen format; the core reads a property's or bookmark's text itself and
 *  refuses, by name, one that is not set or not plain text. Each field's
 *  code joins the paragraph's text, so the page shows it read-only. */
export function DocxFieldControl({ open, onOpenChange, blocker, bookmarks, applying, onSubmit }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  /** Bookmarks a cross-reference can name: body bookmarks Word shows. */
  bookmarks: string[];
  applying: boolean;
  onSubmit: (field: DocxFieldSpec, summary: string) => Promise<boolean>;
}) {
  const [kind, setKind] = useState<DocxFieldSpec['kind']>('date');
  const [format, setFormat] = useState<string>(DATE_FIELD_FORMATS[0]);
  const [property, setProperty] = useState<DocxDocumentProperty>('title');
  const [chosenBookmark, setBookmark] = useState<string | null>(null);
  const bookmark = chosenBookmark !== null && bookmarks.includes(chosenBookmark) ? chosenBookmark : (bookmarks[0] ?? null);
  const today = new Date();
  const kindBlocker = kind === 'ref' && !bookmark ? 'The document body has no bookmarks to refer to' : null;
  const submit = async () => {
    if (kindBlocker) return;
    const propertyLabel = DOCUMENT_PROPERTIES.find((entry) => entry.value === property)?.label ?? property;
    const [field, summary]: [DocxFieldSpec, string] = kind === 'date'
      ? [{ kind, format, result: formatWordDate(format, new Date()) }, 'Inserted a date field']
      : kind === 'doc_property'
        ? [{ kind, name: property }, `Inserted the ${propertyLabel} property`]
        : [{ kind, bookmark: bookmark! }, `Inserted a cross-reference to ${bookmark}`];
    if (await onSubmit(field, summary)) onOpenChange(false);
  };
  const select = (label: string, value: string, set: (value: string) => void, testId: string, options: { value: string; label: string }[]) => (
    <Select value={value} disabled={applying} onValueChange={set}>
      <SelectTrigger aria-label={label} data-testid={testId} className="mt-2 h-7 px-2 text-xs"><SelectValue /></SelectTrigger>
      <SelectContent>
        {options.map((option) => <SelectItem key={option.value} value={option.value} className="text-xs">{option.label}</SelectItem>)}
      </SelectContent>
    </Select>
  );
  return (
    <RibbonPopover icon={<Braces className="h-4 w-4" />} label="Field" blocker={blocker} testId="glass-docx-insert-field" open={open} onOpenChange={onOpenChange}>
      <div className="text-xs font-semibold">Insert field</div>
      <div className="mt-2 flex items-center gap-1" role="radiogroup" aria-label="Field">
        {FIELD_KINDS.map(({ value, label }) => (
          <button key={value} type="button" role="radio" aria-checked={kind === value} disabled={applying}
            data-testid={`glass-docx-field-kind-${value}`} onClick={() => setKind(value)}
            className={cn('h-7 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover', kind === value && 'bg-background-hover text-primary')}>
            {label}
          </button>
        ))}
      </div>
      {kind === 'date' && select('Date format', format, setFormat, 'glass-docx-field-date-format',
        DATE_FIELD_FORMATS.map((value) => ({ value, label: formatWordDate(value, today) })))}
      {kind === 'doc_property' && select('Document property', property, (value) => setProperty(value as DocxDocumentProperty),
        'glass-docx-field-property', DOCUMENT_PROPERTIES)}
      {kind === 'ref' && bookmark && select('Bookmark', bookmark, setBookmark, 'glass-docx-field-bookmark',
        bookmarks.map((value) => ({ value, label: value })))}
      <p className="mt-1.5 text-[11px] text-muted-foreground" data-testid="glass-docx-field-note">
        {kindBlocker ?? (kind === 'date' ? 'Today’s date; Word shows the current date when it updates the field.'
          : kind === 'doc_property' ? 'The value set in Word’s File > Properties.'
            : 'The bookmarked text, repeated.')}
        {' '}The paragraph then reads its field code here, so it turns read-only.
      </p>
      <FormActions applying={applying} disabled={Boolean(kindBlocker)} submitLabel="Insert field" onCancel={() => onOpenChange(false)} onSubmit={() => void submit()} />
    </RibbonPopover>
  );
}

interface PictureControlProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  applying: boolean;
  onChoose: () => Promise<string | null>;
  onSubmit: (image: { imagePath: string; altText: string }) => Promise<boolean>;
}

/** A picture is named by FILE: the host reads it, so its bytes never travel
 *  through the page or into the audit ledger. Alt text is required — the
 *  core refuses an image a screen reader could not describe. */
export function DocxImageControl({ placement, ...props }: PictureControlProps & {
  /** Where it will land, in the user's terms. */
  placement: string;
}) {
  return <PictureControl {...props} icon={<ImageIcon className="h-4 w-4" />} label="Picture" heading="Insert picture"
    note={`${placement} PNG or JPEG, up to 8 MB; wide images are fitted to the text column.`} testId="glass-docx-insert-image" initialAltText="" />;
}

/** Word's Change Picture: the same file form, swapping the picture the
 *  caret is on through the core's `replace_image`. Its saved alt text is
 *  the starting description; remount (key) it per picture. */
export function DocxChangePictureControl({ altText, ...props }: PictureControlProps & {
  /** The alt text the picture has now; empty when it has none. */
  altText: string;
}) {
  return <PictureControl {...props} icon={<ImageUp className="h-4 w-4" />} label="Change" ariaLabel="Change picture" heading="Change picture"
    note="The new picture keeps this one's width and takes its own shape. PNG or JPEG, up to 8 MB." testId="glass-docx-change-image" initialAltText={altText} />;
}

function PictureControl({ open, onOpenChange, blocker, applying, onChoose, onSubmit, icon, label, ariaLabel, heading, note, testId, initialAltText }: PictureControlProps & {
  icon: ReactNode;
  label: string;
  ariaLabel?: string;
  heading: string;
  note: string;
  testId: string;
  initialAltText: string;
}) {
  const [imagePath, setImagePath] = useState<string | null>(null);
  const [altText, setAltText] = useState(initialAltText);
  const name = imagePath?.split(/[\\/]/).pop() ?? null;
  const choose = async () => {
    const chosen = await onChoose();
    if (!chosen) return;
    setImagePath(chosen);
    // A starting point the user is expected to improve, not a description.
    setAltText((current) => current || (chosen.split(/[\\/]/).pop() ?? '').replace(/\.[^.]+$/, '').replace(/[-_]+/g, ' '));
  };
  const submit = async () => {
    if (imagePath && altText.trim() && await onSubmit({ imagePath, altText: altText.trim() })) {
      setImagePath(null);
      setAltText(initialAltText);
      onOpenChange(false);
    }
  };
  return (
    <RibbonPopover icon={icon} label={label} ariaLabel={ariaLabel} blocker={blocker} testId={testId} open={open} onOpenChange={onOpenChange}>
      <div className="text-xs font-semibold">{heading}</div>
      <p className="mt-1 text-[11px] text-muted-foreground">{note}</p>
      <Button variant="outline" size="sm" className="mt-2 h-8 w-full justify-start text-xs" disabled={applying} onClick={() => void choose()} data-testid="glass-docx-choose-image">
        <span className="truncate">{name ?? 'Choose an image…'}</span>
      </Button>
      <Input aria-label="Picture description" value={altText} disabled={applying} className="mt-2 h-8 text-xs"
        placeholder="Describe the picture for someone who cannot see it" onChange={(event) => setAltText(event.target.value)} />
      <FormActions applying={applying} disabled={!imagePath || !altText.trim()} submitLabel={heading} onCancel={() => onOpenChange(false)} onSubmit={() => void submit()} />
    </RibbonPopover>
  );
}

/** `relativeFrom` as Word's Layout dialog words it: `leftMargin` → "left margin". */
const frameName = (relativeFrom: string | null) => (relativeFrom ?? 'its anchor').replace(/([A-Z])/g, ' $1').toLowerCase();

/** Word's Format Picture, in brief: size (aspect locked by default), alt
 *  text, and a floating picture's offsets from the frames it is already
 *  positioned against. A part left as it opened is not sent, and a field
 *  left as it opened sends its saved value (`pictureFormatRequest`), so
 *  Apply changes only what the user changed. */
export function DocxPictureFormatControl({ open, onOpenChange, blocker, picture, trackChanges, applying, onSubmit }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  blocker: string | null;
  /** The one picture the caret is on; null when there is none. */
  picture: DocxImagePlacement | null;
  trackChanges: boolean;
  applying: boolean;
  onSubmit: (format: DocxPictureFormat) => Promise<boolean>;
}) {
  return (
    <RibbonPopover icon={<ImageUpscale className="h-4 w-4" />} label="Format" ariaLabel="Format picture" blocker={blocker}
      testId="glass-docx-format-picture" open={open} onOpenChange={onOpenChange} width="w-72">
      {/* Remounted per opening, so the form starts from the picture as saved. */}
      {open && picture && <PictureFormatForm picture={picture} trackChanges={trackChanges} applying={applying} onCancel={() => onOpenChange(false)}
        onSubmit={async (format) => { if (await onSubmit(format)) onOpenChange(false); }} />}
    </RibbonPopover>
  );
}

function PictureFormatForm({ picture, trackChanges, applying, onCancel, onSubmit }: {
  picture: DocxImagePlacement;
  trackChanges: boolean;
  applying: boolean;
  onCancel: () => void;
  onSubmit: (format: DocxPictureFormat) => Promise<void>;
}) {
  const size = picture.geometry.editSizeTwips;
  const position = picture.kind === 'floating' ? picture.position : null;
  const initial: PictureFormatFields = {
    width: shown(size?.widthTwips ?? null, TWIPS_PER_INCH),
    height: shown(size?.heightTwips ?? null, TWIPS_PER_INCH),
    horizontal: shown(position?.horizontal.offsetTwips ?? null, TWIPS_PER_INCH),
    vertical: shown(position?.vertical.offsetTwips ?? null, TWIPS_PER_INCH),
    altText: picture.altText ?? '',
  };
  const [fields, setFields] = useState(initial);
  // Locked, the side typed last drives the other at the saved shape.
  const [locked, setLocked] = useState(Boolean(size));
  const [driver, setDriver] = useState<'width' | 'height' | null>(null);
  const ratio = size ? size.heightTwips / size.widthTwips : null;
  const setSide = (side: 'width' | 'height', text: string) => {
    setDriver(side);
    setFields((current) => {
      const next = { ...current, [side]: text };
      const value = pictureInches(text, 0);
      if (locked && ratio && value !== null) {
        const other = side === 'width' ? 'height' : 'width';
        next[other] = shown(Math.round((side === 'width' ? value * ratio : value / ratio) * TWIPS_PER_INCH), TWIPS_PER_INCH);
      }
      return next;
    });
  };
  const { sizeTwips: sized, offsetTwips: moved, altText: described } = pictureFormatRequest({
    picture, opened: initial, fields, driver: locked && ratio ? driver : null,
  });
  const invalid = sized === null || moved === null || described === null;
  const nothing = sized === undefined && moved === undefined && described === undefined;
  const field = (key: 'width' | 'height' | 'horizontal' | 'vertical', label: string, hint?: string) => (
    <label className="flex items-center justify-between gap-2 text-xs" title={hint}>
      <span className="text-foreground-secondary">{label}</span>
      <span className="flex items-center gap-1">
        <Input type="number" step={0.1} aria-label={`${label} (inches)`} value={fields[key]} disabled={applying}
          data-testid={`glass-docx-picture-${key}`} className="h-7 w-20 text-xs" placeholder="—"
          onChange={(event) => (key === 'width' || key === 'height'
            ? setSide(key, event.target.value)
            : setFields((current) => ({ ...current, [key]: event.target.value })))} />
        <span className="w-4 text-[11px] text-muted-foreground">"</span>
      </span>
    </label>
  );
  const axis = (key: 'horizontal' | 'vertical', label: string, placed: DocxImageAxisPosition) => field(key,
    `${label} from ${frameName(placed.relativeFrom)}`,
    placed.align ? `Aligned ${placed.align}; an offset replaces the alignment`
      : placed.offsetTwips === null ? 'Placed some other way (a percentage, say); an offset replaces it' : undefined);
  return (<>
    <div className="text-xs font-semibold">Size</div>
    <div className="mt-1.5 space-y-1.5">
      {field('height', 'Height')}
      {field('width', 'Width')}
      <label className="flex items-center gap-2 text-xs">
        <input type="checkbox" className="accent-primary" data-testid="glass-docx-picture-lock" disabled={applying || !ratio}
          checked={locked} onChange={(event) => setLocked(event.target.checked)} />
        Lock aspect ratio
      </label>
    </div>
    <div className="mt-3 text-xs font-semibold">Alt text</div>
    <Textarea aria-label="Picture description" value={fields.altText} disabled={applying} className="mt-1.5 min-h-[56px] text-xs"
      placeholder="Describe the picture for someone who cannot see it" data-testid="glass-docx-picture-alt-text"
      onChange={(event) => setFields((current) => ({ ...current, altText: event.target.value }))} />
    {position && (<>
      <div className="mt-3 text-xs font-semibold">Position</div>
      <div className="mt-1.5 space-y-1.5">
        {axis('horizontal', 'Right', position.horizontal)}
        {axis('vertical', 'Below', position.vertical)}
      </div>
      {moved === null && <p className="mt-1.5 text-[11px] text-muted-foreground" data-testid="glass-docx-picture-position-hint">
        An offset sets both axes; fill in Right and Below, each within 22 inches.
      </p>}
    </>)}
    {trackChanges && <p className="mt-2 text-[11px] text-muted-foreground">Track changes does not record these; they are saved directly.</p>}
    <FormActions applying={applying} disabled={invalid || nothing} submitLabel="Apply" onCancel={onCancel}
      onSubmit={() => void onSubmit({
        ...(sized ? { sizeTwips: sized } : {}),
        ...(described ? { altText: described } : {}),
        ...(moved ? { offsetTwips: moved } : {}),
      })} />
  </>);
}

const INCH = 1440;
const MARGINS: { label: string; detail: string; top: number; side: number }[] = [
  { label: 'Normal', detail: '1" all round', top: INCH, side: INCH },
  { label: 'Narrow', detail: '0.5" all round', top: INCH / 2, side: INCH / 2 },
  { label: 'Moderate', detail: '1" top and bottom, 0.75" sides', top: INCH, side: INCH * 0.75 },
  { label: 'Wide', detail: '1" top and bottom, 2" sides', top: INCH, side: INCH * 2 },
];
const SIZES: { label: string; detail: string; width: number; height: number }[] = [
  { label: 'Letter', detail: '8.5" × 11"', width: 12240, height: 15840 },
  { label: 'A4', detail: '210 × 297 mm', width: 11906, height: 16838 },
  { label: 'Legal', detail: '8.5" × 14"', width: 12240, height: 20160 },
  { label: 'A5', detail: '148 × 210 mm', width: 8391, height: 11906 },
];

function LayoutMenu({ icon, label, blocker, scope, applyTo, testId, children }: {
  icon: ReactNode; label: string; blocker: string | null; scope: string | null; applyTo?: ReactNode; testId: string; children: ReactNode;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" aria-label={label} title={blocker ?? label} disabled={Boolean(blocker)} data-testid={testId}
          onMouseDown={(event) => event.preventDefault()} className={TRIGGER}>
          {icon}<span className="flex items-center gap-0.5">{label}<ChevronDown className="h-2.5 w-2.5" /></span>
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-60">
        {/* The choice says where a setting applies; without one, the core's words do. */}
        {applyTo ?? (scope && <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground" data-testid="glass-docx-layout-scope">{scope}</DropdownMenuLabel>)}
        {children}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function LayoutItem({ label, detail, testId, disabled = false, onSelect }: { label: string; detail: string; testId: string; disabled?: boolean; onSelect: () => void }) {
  return (
    <DropdownMenuItem onSelect={onSelect} disabled={disabled} data-testid={testId} className="flex flex-col items-start gap-0 text-xs">
      <span>{label}</span><span className="text-[10px] text-muted-foreground">{detail}</span>
    </DropdownMenuItem>
  );
}

/** Where a page setup applies when the document has several sections, as
 *  Word's Page Setup "Apply to": the whole document, or the section holding
 *  the caret (`section`, zero-based; null without a caret in the body). */
export interface DocxPageSetupTarget {
  sections: number;
  section: number | null;
  value: 'document' | 'section';
  onChange: (value: 'document' | 'section') => void;
}

function ApplyTo({ target }: { target: DocxPageSetupTarget }) {
  return (<>
    <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground">Apply to</DropdownMenuLabel>
    <DropdownMenuRadioGroup value={target.value} onValueChange={(value) => target.onChange(value === 'section' ? 'section' : 'document')}>
      {/* Choosing where it applies keeps the menu open for the setting. */}
      <DropdownMenuRadioItem value="document" className="text-xs" data-testid="glass-docx-apply-document" onSelect={(event) => event.preventDefault()}>Whole document</DropdownMenuRadioItem>
      <DropdownMenuRadioItem value="section" disabled={target.section === null} className="text-xs" data-testid="glass-docx-apply-section"
        title={target.section === null ? 'Click in the body text of the section to change' : undefined} onSelect={(event) => event.preventDefault()}>
        {target.section === null ? 'This section' : `This section (${target.section + 1} of ${target.sections})`}
      </DropdownMenuRadioItem>
    </DropdownMenuRadioGroup>
    <DropdownMenuSeparator />
  </>);
}

export function DocxLayoutControls({ blocker, scope, target, onSetup }: {
  blocker: string | null;
  /** Which sections a page setup changes, when the document has several. */
  scope: string | null;
  /** Set when the document has several sections. */
  target: DocxPageSetupTarget | null;
  onSetup: (setup: DocxPageSetup, summary: string) => void;
}) {
  const applyTo = target && <ApplyTo target={target} />;
  return (<>
    <LayoutMenu icon={<Ruler className="h-4 w-4" />} label="Margins" blocker={blocker} scope={scope} applyTo={applyTo} testId="glass-docx-layout-margins">
      {MARGINS.map(({ label, detail, top, side }) => (
        <LayoutItem key={label} label={label} detail={detail} testId={`glass-docx-margins-${label.toLowerCase()}`}
          onSelect={() => onSetup({ margins: { topTwips: top, bottomTwips: top, leftTwips: side, rightTwips: side } }, `Set ${label.toLowerCase()} margins`)} />
      ))}
    </LayoutMenu>
    <LayoutMenu icon={<RectangleHorizontal className="h-4 w-4" />} label="Orientation" blocker={blocker} scope={scope} applyTo={applyTo} testId="glass-docx-layout-orientation">
      <LayoutItem label="Portrait" detail="Taller than it is wide" testId="glass-docx-orientation-portrait" onSelect={() => onSetup({ orientation: 'portrait' }, 'Turned the pages to portrait')} />
      <LayoutItem label="Landscape" detail="Wider than it is tall" testId="glass-docx-orientation-landscape" onSelect={() => onSetup({ orientation: 'landscape' }, 'Turned the pages to landscape')} />
    </LayoutMenu>
    <LayoutMenu icon={<Scaling className="h-4 w-4" />} label="Size" blocker={blocker} scope={scope} applyTo={applyTo} testId="glass-docx-layout-size">
      {SIZES.map(({ label, detail, width, height }) => (
        <LayoutItem key={label} label={label} detail={detail} testId={`glass-docx-size-${label.toLowerCase()}`}
          onSelect={() => onSetup({ size: { widthTwips: width, heightTwips: height } }, `Set the page size to ${label}`)} />
      ))}
    </LayoutMenu>
  </>);
}

const SECTION_BREAKS: { kind: DocxBreakKind; label: string; detail: string }[] = [
  { kind: 'section_next_page', label: 'Next Page', detail: 'Start a new section on the next page' },
  { kind: 'section_continuous', label: 'Continuous', detail: 'Start a new section on the same page' },
  { kind: 'section_even_page', label: 'Even Page', detail: 'Start a new section on the next even page' },
  { kind: 'section_odd_page', label: 'Odd Page', detail: 'Start a new section on the next odd page' },
];

/** Layout > Breaks, as Word's: a page or column break at the caret, or a
 *  section break there that the new section's page setup and headers can
 *  differ from. Section breaks are never tracked; while Track changes is on
 *  `sectionBlocker` says so and they are off. */
export function DocxBreakControls({ blocker, sectionBlocker, onBreak }: {
  blocker: string | null;
  sectionBlocker: string | null;
  onBreak: (kind: DocxBreakKind, summary: string) => void;
}) {
  return (
    <LayoutMenu icon={<SeparatorHorizontal className="h-4 w-4" />} label="Breaks" blocker={blocker} scope={null} testId="glass-docx-layout-breaks">
      <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground">Page Breaks</DropdownMenuLabel>
      <LayoutItem label="Page" detail="Start the next page here (the paragraph turns read-only)" testId="glass-docx-break-page"
        onSelect={() => onBreak('page', 'Inserted a page break')} />
      <LayoutItem label="Column" detail="Continue the text in the next column" testId="glass-docx-break-column"
        onSelect={() => onBreak('column', 'Inserted a column break')} />
      <DropdownMenuSeparator />
      <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground" data-testid="glass-docx-break-sections">{sectionBlocker ?? 'Section Breaks'}</DropdownMenuLabel>
      {SECTION_BREAKS.map(({ kind, label, detail }) => (
        <LayoutItem key={kind} label={label} detail={detail} testId={`glass-docx-break-${kind.replace(/_/g, '-')}`} disabled={Boolean(sectionBlocker)}
          onSelect={() => onBreak(kind, `Inserted a section break (${label.toLowerCase()})`)} />
      ))}
    </LayoutMenu>
  );
}

/** Word's Page Number at the caret in a header or footer: the page's
 *  number, or it "of" the page count (Page X of Y) in one edit. Alignment
 *  is Home > Paragraph's. */
export function DocxPageNumberControl({ blocker, testId, onInsert }: {
  blocker: string | null;
  testId: string;
  onInsert: (pageCount: boolean) => void;
}) {
  return (
    <LayoutMenu icon={<FileDigit className="h-4 w-4" />} label="Page Number" blocker={blocker} scope={null} testId={testId}>
      <LayoutItem label="Page number" detail="The page's number at the caret, as in 2" testId="glass-docx-page-number-plain"
        onSelect={() => onInsert(false)} />
      <LayoutItem label="Page X of Y" detail="The number and the page count at the caret, as in 2 of 9" testId="glass-docx-page-number-of-pages"
        onSelect={() => onInsert(true)} />
    </LayoutMenu>
  );
}

/** Word's Close Header and Footer, its name on two lines as Word draws it. */
export function DocxCloseHeaderFooterButton({ onClose }: { onClose: () => void }) {
  return (
    <button type="button" aria-label="Close Header and Footer" title="Close Header and Footer (Esc)" data-testid="glass-docx-close-header-footer"
      onMouseDown={(event) => event.preventDefault()} onClick={onClose} className={TRIGGER}>
      <CircleX className="h-4 w-4" /><span className="max-w-24 text-center leading-[11px]">Close Header and Footer</span>
    </button>
  );
}

/** Undo and Redo, exactly as the keys: typing inside a paragraph is the
 *  browser's own undo; after a paragraph break, a join or any other change
 *  the browser cannot take back, each press restores the save before (or
 *  after) in the working version, and the pages are laid out again. */
export function DocxHistoryControls({ blocker, onStep }: {
  blocker: string | null;
  onStep: (direction: 'undo' | 'redo') => void;
}) {
  const redoKeys = modifier === '⌘' ? '⇧⌘Z' : 'Ctrl+Y';
  return (<>
    <WorkbenchRibbonButton icon={<Undo2 className="h-4 w-4" />} label="Undo" title={blocker ?? `Undo (${modifier}Z)`}
      disabled={Boolean(blocker)} testId="glass-docx-undo" onClick={() => onStep('undo')} />
    <WorkbenchRibbonButton icon={<Redo2 className="h-4 w-4" />} label="Redo" title={blocker ?? `Redo (${redoKeys})`}
      disabled={Boolean(blocker)} testId="glass-docx-redo" onClick={() => onStep('redo')} />
  </>);
}

/** Where the caret sits in a table, for Layout > Rows & Columns and Merge. */
export interface DocxTableCaret {
  /** Zero-based row of the caret's cell. */
  row: number;
  rowCount: number;
  headerRows: number;
  /** Grid columns the caret's cell spans, and the table's grid columns. */
  columnSpan: number;
  columns: number;
  /** The caret's cell starts or continues a merge down rows. */
  mergedDown: boolean;
  /** Cells the selection touches (1 for a caret). */
  selectedCells: number;
  /** The rectangle those cells make from the top-left one, as `merge_cells`
   *  counts it, or null when they do not start one there. */
  merge: { rows: number; columns: number } | null;
}

/** Layout > Rows & Columns while the caret is in a table cell, as Word's
 *  Table Layout tab: a row above or below the caret's, a column left or right
 *  of its cell, delete its row, its columns or the table, and repeat the rows
 *  down to it as header rows. Tracked, rows and the table are recorded as
 *  Word records them; header rows are not, and columns refuse (`untracked`
 *  says so). Row and column edits need one cell. */
export function DocxTableControls({ caret, blocker, untracked, onEdit }: {
  caret: DocxTableCaret;
  blocker: string | null;
  /** Why a column edit is off while Track changes is on. */
  untracked: string | null;
  onEdit: (action: DocxTableAction, summary: string) => void;
}) {
  const oneCell = blocker ?? (caret.selectedCells > 1 ? 'Place the caret in one cell' : null);
  const columnBlocker = oneCell ?? untracked;
  const insert = (position: DocxRowPosition) => onEdit({ kind: 'insert_rows', position, count: 1 }, `Inserted a row ${position}`);
  const insertColumn = (position: DocxColumnPosition) => onEdit({ kind: 'insert_column', position }, `Inserted a column ${position === 'left' ? 'to the left' : 'to the right'}`);
  const header = caret.row < caret.headerRows;
  const lastRow = caret.rowCount === 1 ? 'The table has one row; delete the table instead' : null;
  const lastColumn = untracked ?? (caret.columnSpan >= caret.columns ? 'The table has no other column; delete the table instead' : null);
  return (<>
    <WorkbenchRibbonButton icon={<BetweenHorizontalStart className="h-4 w-4" />} label="Insert Above" title={oneCell ?? 'Insert a row above'}
      disabled={Boolean(oneCell)} testId="glass-docx-table-insert-above" onClick={() => insert('above')} />
    <WorkbenchRibbonButton icon={<BetweenHorizontalEnd className="h-4 w-4" />} label="Insert Below" title={oneCell ?? 'Insert a row below'}
      disabled={Boolean(oneCell)} testId="glass-docx-table-insert-below" onClick={() => insert('below')} />
    <WorkbenchRibbonButton icon={<BetweenVerticalStart className="h-4 w-4" />} label="Insert Left" title={columnBlocker ?? 'Insert a column to the left'}
      disabled={Boolean(columnBlocker)} testId="glass-docx-table-insert-left" onClick={() => insertColumn('left')} />
    <WorkbenchRibbonButton icon={<BetweenVerticalEnd className="h-4 w-4" />} label="Insert Right" title={columnBlocker ?? 'Insert a column to the right'}
      disabled={Boolean(columnBlocker)} testId="glass-docx-table-insert-right" onClick={() => insertColumn('right')} />
    <LayoutMenu icon={<Trash2 className="h-4 w-4" />} label="Delete" blocker={oneCell} scope={null} testId="glass-docx-table-delete">
      <DropdownMenuItem disabled={Boolean(lastColumn)} title={lastColumn ?? undefined} onSelect={() => onEdit({ kind: 'delete_column' }, 'Deleted a column')}
        data-testid="glass-docx-table-delete-column" className="flex flex-col items-start gap-0 text-xs">
        <span>Delete Columns</span><span className="text-[10px] text-muted-foreground">{lastColumn ?? (caret.columnSpan > 1 ? `The ${caret.columnSpan} columns under the caret's cell` : "The caret's column")}</span>
      </DropdownMenuItem>
      <DropdownMenuItem disabled={Boolean(lastRow)} title={lastRow ?? undefined} onSelect={() => onEdit({ kind: 'delete_rows', count: 1 }, 'Deleted a row')}
        data-testid="glass-docx-table-delete-row" className="flex flex-col items-start gap-0 text-xs">
        <span>Delete Rows</span><span className="text-[10px] text-muted-foreground">{lastRow ?? `Row ${caret.row + 1}`}</span>
      </DropdownMenuItem>
      <LayoutItem label="Delete Table" detail="The whole table" testId="glass-docx-table-delete-table"
        onSelect={() => onEdit({ kind: 'delete_table' }, 'Deleted a table')} />
    </LayoutMenu>
    <WorkbenchRibbonButton icon={<Rows3 className="h-4 w-4" />} label="Header Rows" pressed={header} disabled={Boolean(oneCell)}
      title={oneCell ?? (header
        ? `Rows 1–${caret.headerRows} repeat at the top of each page; click to stop repeating from row ${caret.row + 1}`
        : `Repeat rows 1–${caret.row + 1} at the top of each page`)}
      testId="glass-docx-table-header-rows"
      onClick={() => onEdit({ kind: 'set_header_rows', count: header ? caret.row : caret.row + 1 }, header ? 'Stopped repeating header rows' : 'Repeated header rows')} />
  </>);
}

/** Layout > Merge, as Word's: merge the selected cells into the top-left
 *  one, or split the caret's cell, merged across columns, into one cell per
 *  column. Neither is tracked (`untracked` says so while Track changes is
 *  on). */
export function DocxMergeControls({ caret, blocker, untracked, onEdit }: {
  caret: DocxTableCaret;
  blocker: string | null;
  untracked: string | null;
  onEdit: (action: DocxTableAction, summary: string) => void;
}) {
  const merge = caret.merge;
  const mergeBlocker = blocker ?? untracked ?? (caret.selectedCells < 2 ? 'Select two or more cells to merge'
    : !merge ? 'Select a rectangle of cells to merge' : null);
  const splitBlocker = blocker ?? untracked ?? (caret.selectedCells > 1 ? 'Place the caret in one cell'
    : caret.columnSpan < 2 ? 'Split Cells splits a cell merged across columns; this cell spans one'
      : caret.mergedDown ? 'This cell is also merged down rows; split it in Word' : null);
  return (<>
    <WorkbenchRibbonButton icon={<TableCellsMerge className="h-4 w-4" />} label="Merge Cells"
      title={mergeBlocker ?? `Merge ${caret.selectedCells} cells into one`} disabled={Boolean(mergeBlocker)} testId="glass-docx-table-merge"
      onClick={() => merge && onEdit({ kind: 'merge_cells', rows: merge.rows, columns: merge.columns }, `Merged ${caret.selectedCells} cells`)} />
    <WorkbenchRibbonButton icon={<TableCellsSplit className="h-4 w-4" />} label="Split Cells"
      title={splitBlocker ?? `Split into ${caret.columnSpan} cells, one per column`} disabled={Boolean(splitBlocker)} testId="glass-docx-table-split"
      onClick={() => onEdit({ kind: 'split_cell' }, `Split a cell into ${caret.columnSpan}`)} />
  </>);
}

/** Step through tracked changes and resolve the one in view, as Word's
 *  Review tab does. `index` is zero-based; -1 means none is in view yet. */
export function DocxChangeNavigator({ count, index, blocker, onPrevious, onNext, onAccept, onReject }: {
  count: number;
  index: number;
  blocker: string | null;
  onPrevious: () => void;
  onNext: () => void;
  onAccept: () => void;
  onReject: () => void;
}) {
  const none = count === 0 ? 'This document has no tracked changes' : null;
  const unselected = none ?? (index < 0 ? 'Step to a change with Next first' : null);
  return (<>
    <WorkbenchRibbonButton compact icon={<ChevronLeft className="h-4 w-4" />} label="Previous change" disabled={Boolean(none)} title={none ?? 'Previous change'}
      testId="glass-docx-change-previous" onClick={onPrevious} />
    <span className="w-12 shrink-0 text-center text-[11px] tabular-nums text-foreground-secondary" data-testid="glass-docx-change-position">
      {count === 0 ? '0' : `${index < 0 ? '–' : index + 1} / ${count}`}
    </span>
    <WorkbenchRibbonButton compact icon={<ChevronRight className="h-4 w-4" />} label="Next change" disabled={Boolean(none)} title={none ?? 'Next change'}
      testId="glass-docx-change-next" onClick={onNext} />
    <WorkbenchRibbonButton icon={<Check className="h-4 w-4" />} label="Accept" disabled={Boolean(blocker ?? unselected)}
      title={blocker ?? unselected ?? 'Accept this change'} testId="glass-docx-change-accept" onClick={onAccept} />
    <WorkbenchRibbonButton icon={<X className="h-4 w-4" />} label="Reject" disabled={Boolean(blocker ?? unselected)}
      title={blocker ?? unselected ?? 'Reject this change'} testId="glass-docx-change-reject" onClick={onReject} />
  </>);
}

export type DocxMarkupMode = 'all' | 'none';

/** How revisions are SHOWN. It changes nothing in the document. */
export function DocxMarkupMenu({ value, onChange }: { value: DocxMarkupMode; onChange: (mode: DocxMarkupMode) => void }) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" aria-label="Markup display" title="How tracked changes are shown" data-testid="glass-docx-markup"
          onMouseDown={(event) => event.preventDefault()} className={TRIGGER}>
          <Eye className="h-4 w-4" />
          <span className="flex items-center gap-0.5">{value === 'all' ? 'All markup' : 'No markup'}<ChevronDown className="h-2.5 w-2.5" /></span>
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-60">
        <LayoutItem label="All markup" detail="Insertions underlined, deletions struck through" testId="glass-docx-markup-all" onSelect={() => onChange('all')} />
        <LayoutItem label="No markup" detail="Read the document as if every change were accepted" testId="glass-docx-markup-none" onSelect={() => onChange('none')} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
