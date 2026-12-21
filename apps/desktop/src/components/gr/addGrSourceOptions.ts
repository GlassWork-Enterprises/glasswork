/** One file-picker filter: the dialog offers it first, then "All files". */
export interface GrFileFilter {
  name: string;
  extensions: string[];
}

export interface GrSourceDialogOptions {
  localFiles: boolean;
  localFolders: boolean;
  urls: boolean;
  copiedText: boolean;
  trustedDomains: boolean;
  blankSpreadsheets: boolean;
  blankPresentations: boolean;
  /** The surface's own list of files it can take. */
  fileFilter: GrFileFilter;
}

export const DEFAULT_GR_SOURCE_DIALOG_OPTIONS: GrSourceDialogOptions = {
  localFiles: true,
  localFolders: true,
  urls: true,
  copiedText: true,
  trustedDomains: true,
  blankSpreadsheets: false,
  blankPresentations: false,
  fileFilter: {
    name: 'Readable sources',
    extensions: ['txt', 'md', 'csv', 'json', 'html', 'xml', 'pdf', 'docx', 'png', 'jpg', 'jpeg', 'tif', 'tiff', 'webp', 'xlsx'],
  },
};
