/** Slide images one revision keeps: the slide shown, the next one, and the few before it. */
export const SLIDE_IMAGES_KEPT = 5;

/**
 * The images of the slides last shown, by slide index, for ONE revision of
 * one deck: going back to a slide, or on to the one prepared after the
 * current slide came up, shows it without asking the host again. Every image
 * that leaves is handed to `release` exactly once — when it is the least
 * recently used past `capacity`, on `clear`, or as soon as its load lands
 * after either — so no Blob URL outlives its place here.
 */
export class SlideImages<T> {
  // Least recently used first.
  private readonly entries = new Map<number, { image?: T; loading: Promise<T> }>();

  constructor(
    private readonly load: (slideIndex: number) => Promise<T>,
    private readonly release: (image: T) => void,
    private readonly capacity = SLIDE_IMAGES_KEPT,
  ) {}

  /** The slide's image, when it is kept and loaded. */
  peek(slideIndex: number): T | undefined {
    return this.entries.get(slideIndex)?.image;
  }

  /** The slide's image, loaded now unless it is kept or already loading; the slide becomes the most recently used. */
  get(slideIndex: number): Promise<T> {
    const kept = this.entries.get(slideIndex);
    if (kept) {
      this.entries.delete(slideIndex);
      this.entries.set(slideIndex, kept);
      return kept.loading;
    }
    const entry: { image?: T; loading: Promise<T> } = {
      loading: this.load(slideIndex).then((image) => {
        if (this.entries.get(slideIndex) !== entry) {
          this.release(image);
          throw new Error('The slide image was dropped before it loaded');
        }
        entry.image = image;
        return image;
      }, (cause) => {
        // Forgotten, so opening the slide again asks again.
        if (this.entries.get(slideIndex) === entry) this.entries.delete(slideIndex);
        throw cause;
      }),
    };
    this.entries.set(slideIndex, entry);
    for (const [oldest, dropped] of this.entries) {
      if (this.entries.size <= this.capacity) break;
      this.entries.delete(oldest);
      if (dropped.image !== undefined) this.release(dropped.image);
    }
    return entry.loading;
  }

  /** Drop every image: the revision they show is no longer the one open. */
  clear(): void {
    for (const { image } of this.entries.values()) if (image !== undefined) this.release(image);
    this.entries.clear();
  }
}
