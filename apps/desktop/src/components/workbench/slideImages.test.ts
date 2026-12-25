import { describe, expect, it } from 'vitest';
import { SlideImages } from './slideImages';

/** A cache over loads the test settles by hand, recording every release. */
function harness(capacity: number) {
  const pending = new Map<string, { resolve: (image: string) => void; reject: (cause: Error) => void }>();
  const loads: number[] = [];
  const released: string[] = [];
  const images = new SlideImages<string>((slideIndex) => {
    loads.push(slideIndex);
    const name = `slide-${slideIndex}#${loads.length}`;
    return new Promise((resolve, reject) => { pending.set(name, { resolve: () => resolve(name), reject }); });
  }, (image) => { released.push(image); }, capacity);
  const land = (name: string) => pending.get(name)!.resolve(name);
  return { images, loads, released, pending, land };
}

describe('SlideImages', () => {
  it('shows a kept slide without loading it again and releases the least recently used past its capacity', async () => {
    const { images, loads, released, land } = harness(3);
    for (const slide of [0, 1, 2]) {
      const loading = images.get(slide);
      land(`slide-${slide}#${slide + 1}`);
      await loading;
    }
    expect(images.peek(1)).toBe('slide-1#2');
    // Going back to slide 0 reuses it and makes slide 1 the oldest.
    await expect(images.get(0)).resolves.toBe('slide-0#1');
    expect(loads).toEqual([0, 1, 2]);
    const fourth = images.get(3);
    expect(released).toEqual(['slide-1#2']);
    expect(images.peek(1)).toBeUndefined();
    expect(images.peek(0)).toBe('slide-0#1');
    land('slide-3#4');
    await fourth;
    // A slide asked for twice while loading is loaded once.
    const twice = [images.get(4), images.get(4)];
    land('slide-4#5');
    await Promise.all(twice);
    expect(loads).toEqual([0, 1, 2, 3, 4]);
  });

  it('releases every image exactly once, including one that lands after it was dropped', async () => {
    const { images, released, land } = harness(2);
    const first = images.get(0);
    const second = images.get(1);
    land('slide-1#2');
    await second;
    // Slide 0 is still loading when slide 2 pushes it out.
    const third = images.get(2);
    expect(released).toEqual([]);
    land('slide-0#1');
    await expect(first).rejects.toThrow('dropped');
    expect(released).toEqual(['slide-0#1']);
    expect(images.peek(0)).toBeUndefined();
    // The revision changes while slide 2 is loading.
    images.clear();
    expect(released).toEqual(['slide-0#1', 'slide-1#2']);
    land('slide-2#3');
    await expect(third).rejects.toThrow('dropped');
    expect(released).toEqual(['slide-0#1', 'slide-1#2', 'slide-2#3']);
    // Cleared, it loads afresh and never hands back a released image.
    const again = images.get(1);
    land('slide-1#4');
    await expect(again).resolves.toBe('slide-1#4');
    images.clear();
    expect(released).toEqual(['slide-0#1', 'slide-1#2', 'slide-2#3', 'slide-1#4']);
  });

  it('forgets a slide whose load failed, so opening it again asks again', async () => {
    const { images, loads, released, pending, land } = harness(3);
    const failed = images.get(0);
    pending.get('slide-0#1')!.reject(new Error('Presentation changed outside GlassWork; reload before rendering'));
    await expect(failed).rejects.toThrow('changed outside GlassWork');
    expect(images.peek(0)).toBeUndefined();
    const retried = images.get(0);
    land('slide-0#2');
    await expect(retried).resolves.toBe('slide-0#2');
    expect(loads).toEqual([0, 0]);
    expect(released).toEqual([]);
  });
});
