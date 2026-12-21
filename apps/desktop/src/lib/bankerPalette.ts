/**
 * Banker color palette (Track J groundwork): the ten professional swatches
 * the grid's font-color and fill-color pickers present. The first four are
 * the AutoColor convention hexes (lib/autoColor.ts), imported so the picker
 * and AutoColor can never drift apart. This const is intentionally the ONLY
 * palette surface for now — a future Track J brand-palette setting replaces
 * the constant with a configurable source behind the same shape, with no
 * picker changes.
 */

import {
  AUTOCOLOR_CROSS_SHEET_COLOR,
  AUTOCOLOR_EXTERNAL_COLOR,
  AUTOCOLOR_FORMULA_COLOR,
  AUTOCOLOR_INPUT_COLOR,
} from '@/lib/autoColor';

/** One picker swatch: `name` is the hover title, `hex` is "#RRGGBB". */
export interface BankerSwatch {
  name: string;
  hex: string;
}

export const BANKER_PALETTE: readonly BankerSwatch[] = [
  { name: 'Black', hex: AUTOCOLOR_FORMULA_COLOR },
  { name: 'Input blue', hex: AUTOCOLOR_INPUT_COLOR },
  { name: 'Cross-sheet green', hex: AUTOCOLOR_CROSS_SHEET_COLOR },
  { name: 'External purple', hex: AUTOCOLOR_EXTERNAL_COLOR },
  { name: 'Negative red', hex: '#C00000' },
  { name: 'Caution orange', hex: '#ED7D31' },
  { name: 'Muted grey', hex: '#808080' },
  { name: 'Input fill blue', hex: '#DDEBF7' },
  { name: 'Assumption fill yellow', hex: '#FFF2CC' },
  { name: 'White', hex: '#FFFFFF' },
];
