# @glasswork/paged-surface

Viewport mechanics for a paged document reader: zoom modes (`custom`, `fit_width`, `fit_page`) clamped to 0.25x–4x, view modes, quarter-turn rotation and the page box a scale and rotation give. A page is only its size in points, so GlassWork's PDF and DOCX readers share it without sharing any format semantics.

```ts
import { pagedSurfaceScale, rotatedPageSize } from '@glasswork/paged-surface';

const scale = pagedSurfaceScale({ page, rotationDegrees: 90, mode: 'fit_width', customScale: 1, viewport });
const { width, height } = rotatedPageSize(page, 90, scale); // CSS px of the rotated page box
```

It has no dependencies and imports nothing. Build: `corepack pnpm build`. Tests, including the import check: `corepack pnpm test`.
