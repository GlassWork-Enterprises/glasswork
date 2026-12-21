// Printing must never accept missing artwork merely because text extracted.
// Inspect stylesheet rules too: print-only backgrounds are absent from the
// screen's computed style. Keep the input contract deliberately self-contained:
// judge what the DOM references, never only what happened to load, so the
// verdict does not depend on the network.
(async () => {
  const label = value => String(value).slice(0, 180);
  const fail = message => { throw new Error(message); };
  // One bound for the whole preflight, the synchronous scan included: the
  // job timeout must be left for loading and printing.
  const deadline = performance.now() + 10000;
  const TIMED_OUT = 'PDF asset checks did not finish within 10 seconds.';
  // Computed style only backstops what the stylesheet and inline scans
  // cannot see (presentation attributes, script-built styles), and only
  // these properties can carry an image URL. Reading every longhand of
  // every element and both pseudo-elements cost ~1,100 serializations per
  // node, enough for a large table to exhaust the job timeout.
  const URL_PROPERTIES = ['background-image', 'border-image-source', 'list-style-image', 'mask-image', '-webkit-mask-image', '-webkit-mask-box-image-source', '-webkit-box-reflect', 'content', 'cursor', 'shape-outside', 'filter', 'clip-path', 'fill', 'stroke', 'marker-start', 'marker-mid', 'marker-end'];
  // Chromium serializes url() arguments as quoted strings. Unquoted
  // authored values are accepted too; escaped/ambiguous URLs fail closed.
  const URL_PATTERN = /url\(\s*(?:"([^"\\]*)"|'([^'\\]*)'|([^\s)'"\\]+))\s*\)/gi;
  const images = new Map();
  const add = (url, source) => {
    if (!url || url.startsWith('#')) return;
    if (!/^data:image\/(png|jpeg|webp|gif)(?:;|,)/i.test(url)) {
      fail(`Unsupported image asset ${label(url)} (${source}). Use assets:[{name,path}] with asset:name, or an inline PNG/JPEG/WebP/GIF data URI; external URLs and SVG image files are unsupported (inline SVG markup is supported).`);
    }
    images.set(url, source);
  };
  const inspectStyle = (style, source, properties = style) => {
    for (const property of properties) {
      const value = style.getPropertyValue(property);
      if (/\b(?:-webkit-)?image-set\(/i.test(value)) {
        fail(`Unsupported image-set in ${source}; use a single inline image URL.`);
      }
      const urls = value.matchAll(URL_PATTERN);
      let count = 0;
      for (const match of urls) {
        count += 1;
        add(match[1] ?? match[2] ?? match[3], `${source} ${property}`);
      }
      if ((value.match(/url\(/gi) || []).length !== count) {
        fail(`Unsupported escaped image URL in ${source}; use asset:name or an inline data URI.`);
      }
    }
  };
  const inspectRules = rules => {
    for (const rule of rules) {
      if (rule.type === CSSRule.IMPORT_RULE) fail('External CSS imports are unsupported; inline the stylesheet.');
      if (rule.type === CSSRule.FONT_FACE_RULE) {
        // fonts.ready only waits; a failed face resolves it too and prints
        // in a fallback font. Only inline font data is self-contained.
        const src = rule.style.getPropertyValue('src');
        let count = 0;
        for (const match of src.matchAll(URL_PATTERN)) {
          count += 1;
          const url = match[1] ?? match[2] ?? match[3];
          if (!/^data:/i.test(url)) fail(`External font source ${label(url)} is unsupported; inline the font as a data: URI.`);
        }
        if ((src.match(/url\(/gi) || []).length !== count) fail('Unsupported escaped font URL; inline the font as a data: URI.');
        continue;
      }
      if (rule.style) inspectStyle(rule.style, 'stylesheet');
      if (rule.cssRules) inspectRules(rule.cssRules);
    }
  };
  let timer;
  try {
    const external = document.querySelector('link[rel~="stylesheet" i][href], script[src]');
    if (external?.localName === 'link') fail(`External stylesheet ${label(external.getAttribute('href'))} is unsupported; inline the CSS in a <style> element.`);
    if (external) fail(`Script src ${label(external.getAttribute('src'))} is unsupported; inline the script.`);
    // SVG <script> loads through href/xlink:href, which script[src] misses.
    for (const script of document.querySelectorAll('script')) {
      const href = script.getAttribute('href') || script.getAttribute('xlink:href');
      if (href && !/^data:/i.test(href)) fail(`Script href ${label(href)} is unsupported; inline the script.`);
    }
    for (const sheet of document.styleSheets) {
      if (sheet.href) fail(`External stylesheet ${label(sheet.href)} is unsupported; inline the CSS.`);
      inspectRules(sheet.cssRules);
    }
    if (document.querySelector('iframe,object,embed,video')) {
      fail('Embedded frames, objects and video are unsupported in PDF HTML; use inline images.');
    }
    for (const img of document.images) {
      if (img.srcset || img.closest('picture')) fail('Responsive images are unsupported for PDF printing; use one img src.');
      const src = img.getAttribute('src');
      if (!src) fail('Image has no src; supply an inline image or asset:name.');
      add(src, 'img');
    }
    for (const node of document.querySelectorAll('*')) {
      if (performance.now() > deadline) fail(TIMED_OUT);
      if (node.style) inspectStyle(node.style, 'inline style');
      inspectStyle(getComputedStyle(node), 'computed style', URL_PROPERTIES);
      for (const pseudo of ['::before', '::after']) {
        // A pseudo-element without content does not render.
        const style = getComputedStyle(node, pseudo);
        if (style.content !== 'none' && style.content !== 'normal') inspectStyle(style, `computed ${pseudo} style`, URL_PROPERTIES);
      }
    }
    for (const node of document.querySelectorAll('svg image,svg feImage,svg use')) {
      add(node.getAttribute('href') || node.getAttribute('xlink:href'), 'SVG image');
    }
    await Promise.race([
      Promise.all([
        document.fonts.ready,
        ...[...images].map(async ([url, source]) => {
          const img = new Image();
          img.src = url;
          try {
            await img.decode();
          } catch {
            fail(`Image failed to decode: ${label(url)} (${source}). Check the mapped file or data URI; no PDF was printed.`);
          }
          if (!img.naturalWidth || !img.naturalHeight) fail(`Image has no pixels: ${label(url)} (${source}).`);
        }),
        ...[...document.images].map(img => img.decode().catch(() => fail(`Image failed to load in document: ${label(img.getAttribute('src'))}.`))),
      ]),
      new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(TIMED_OUT)), Math.max(0, deadline - performance.now())); }),
    ]);
    const brokenFont = [...document.fonts].find(face => face.status === 'error');
    if (brokenFont) fail(`Font ${label(brokenFont.family)} failed to load; inline a valid font as a data: URI.`);
    return {ok: true, imageCount: images.size};
  } catch (error) {
    return {ok: false, error: String(error.message || error)};
  } finally {
    clearTimeout(timer);
  }
})()
