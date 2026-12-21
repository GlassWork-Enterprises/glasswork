# @glasswork/glassdocx-editor

Framework-independent GlassDocx transaction builders and comment/revision review models. Uses the public `@glasswork/glassdocx/types` semantic contracts. It does not render documents or write files.

```ts
import { textRangeTransaction, replyCommentTransaction } from '@glasswork/glassdocx-editor';

const edit = textRangeTransaction({ revision, anchor, range, text: 'Updated', trackChanges: true });
const reply = replyCommentTransaction({ revision, parentId: comment.id, text: 'Confirmed.' });
```

Transactions retain the exact source revision. Apply them through the Rust core or a typed host adapter, check the verification receipt, then publish through the host. Table builders accept cell matrices; clipboard parsing stays in the host.

Build: `corepack pnpm build`. Independent ESM consumer tests: `corepack pnpm test`.
