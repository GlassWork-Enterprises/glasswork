import { useId, type ReactNode } from 'react';
import { WorkbenchRibbon } from '../WorkbenchRibbon';

export {
  WorkbenchRibbonGroup as SpreadsheetRibbonGroup,
  WorkbenchRibbonButton as SpreadsheetRibbonButton,
  WorkbenchRibbonToggle as SpreadsheetRibbonToggle,
} from '../WorkbenchRibbon';

export const SPREADSHEET_RIBBON_TABS = [
  'home',
  'insert',
  'page_layout',
  'formulas',
  'data',
  'view',
  'developer',
] as const;

export type SpreadsheetRibbonTab = (typeof SPREADSHEET_RIBBON_TABS)[number];

const TAB_LABELS: Record<SpreadsheetRibbonTab, string> = {
  home: 'Home',
  insert: 'Insert',
  page_layout: 'Page Layout',
  formulas: 'Formulas',
  data: 'Data',
  view: 'View',
  developer: 'Developer',
};

export interface SpreadsheetRibbonProps {
  activeTab: SpreadsheetRibbonTab;
  onTabChange: (tab: SpreadsheetRibbonTab) => void;
  panels: Record<SpreadsheetRibbonTab, ReactNode>;
}

const TABS = SPREADSHEET_RIBBON_TABS.map((id) => ({ id, label: TAB_LABELS[id] }));

/** Spreadsheet owns commands; Workbench supplies the shared ribbon chrome. */
export function SpreadsheetRibbon(props: SpreadsheetRibbonProps) {
  const id = useId();
  return (
    <WorkbenchRibbon
      {...props}
      idPrefix={`spreadsheet-ribbon-${id}`}
      testIdPrefix="spreadsheet-ribbon"
      ariaLabel="Spreadsheet ribbon"
      tabs={TABS}
    />
  );
}
