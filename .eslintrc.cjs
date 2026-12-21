module.exports = {
  root: true,
  env: { browser: true, es2020: true },
  extends: [
    'eslint:recommended',
    'plugin:@typescript-eslint/recommended',
    'plugin:react-hooks/recommended',
  ],
  ignorePatterns: ['dist', '.eslintrc.cjs'],
  parser: '@typescript-eslint/parser',
  plugins: ['react-refresh'],
  rules: {
    'react-refresh/only-export-components': [
      'warn',
      { allowConstantExport: true },
    ],
    '@typescript-eslint/no-unused-vars': ['warn', { argsIgnorePattern: '^_' }],
    // In the Tauri shell, tauri-plugin-dialog makes window.confirm async:
    // its Promise is always truthy, so a guard on it never stops anything.
    'no-restricted-properties': [
      'error',
      ...['window', 'globalThis', 'self'].map((object) => ({
        object,
        property: 'confirm',
        message: 'Use confirmAction from @/lib/confirmAction.',
      })),
    ],
    'no-restricted-globals': [
      'error',
      { name: 'confirm', message: 'Use confirmAction from @/lib/confirmAction.' },
    ],
  },
};
