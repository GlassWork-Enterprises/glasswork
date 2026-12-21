import type { SlideComment, SlideShape } from '@/lib/ipc/glassSlides';
import { commentByline, commentStateLabel } from './slidesRibbonUtils';

/**
 * One slide's review comments, as the core reads them: each thread with its
 * replies, its state, and the object it is attached to, which a click
 * selects. Read-only: GlassSlides writes no comments.
 */
export function SlidesCommentList({ comments, shapes, busy, onSelectObject }: {
  comments: SlideComment[];
  shapes: SlideShape[];
  busy: boolean;
  onSelectObject: (shapeId: string) => void;
}) {
  return (
    <section className="mt-3 text-xs" aria-label="Slide comments" data-testid="glass-slides-comments">
      <h3 className="mb-2 text-muted-foreground">{!comments.length ? 'No comments on this slide.'
        : `${comments.length === 1 ? '1 comment' : `${comments.length} comments`} · read-only; reply or resolve in PowerPoint`}</h3>
      <ol className="space-y-2">
        {comments.map((comment) => {
          const target = comment.anchor && shapes.find((shape) => shape.anchor.shape_id === comment.anchor?.shape_id);
          const state = commentStateLabel(comment);
          return (
            <li key={comment.id} className="rounded border border-border p-2" data-testid="glass-slides-comment">
              <div className="flex items-center justify-between gap-2 text-muted-foreground">
                <span>{commentByline(comment)}</span>
                {state && <span className="text-status-green" data-testid="glass-slides-comment-state">{state}</span>}
              </div>
              <p className="mt-1 whitespace-pre-wrap">{comment.text}</p>
              {target && <button type="button" disabled={busy} className="mt-1 text-primary hover:underline disabled:opacity-50"
                onClick={() => onSelectObject(target.anchor.shape_id)}>On {target.name}</button>}
              {comment.replies.length > 0 && <ol className="mt-2 space-y-1 border-l border-border pl-2">
                {comment.replies.map((reply) => (
                  <li key={reply.id} data-testid="glass-slides-comment-reply">
                    <span className="text-muted-foreground">{commentByline(reply)}</span>
                    <p className="whitespace-pre-wrap">{reply.text}</p>
                  </li>
                ))}
              </ol>}
            </li>
          );
        })}
      </ol>
    </section>
  );
}
