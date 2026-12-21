import { describe, expect, it } from 'vitest';
import {
  bestClaimWindow,
  citationWindowForClaim,
  claimFromPrecedingText,
} from './citationHighlight';

// The passage shapes here mirror the real failure case: a Wikipedia chunk
// whose opening text is unrelated to the cited fact, which sits mid-chunk.
const CHUNK = [
  'Andrea Cipolla. [ 243 ] On 23 July 2025, Sinner announced that he had reappointed his former fitness trainer.',
  "Sinner's father, a chef, cooks for the team at major tournaments.",
  'Sinner resides in Monte Carlo in Monaco, where he moved at the age of 18.',
  'He is fluent in German, Italian, and English, with German being his first language.',
  'He grew up in a German-speaking household and attended a primary school where instruction was in German.',
  'His Italian improved greatly after moving to Bordighera at the age of 13.',
].join(' ');

describe('bestClaimWindow', () => {
  it('finds the mid-chunk sentence that supports the claim', () => {
    const claim =
      'He grew up in a German-speaking household and attended a primary school where German was the language of instruction';
    const window = bestClaimWindow(CHUNK, claim);
    expect(window).not.toBeNull();
    const highlighted = CHUNK.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('German-speaking household');
    expect(highlighted).not.toContain('Andrea Cipolla');
  });

  it('finds the residence claim, not the chunk opening', () => {
    const claim = 'He now resides in Monte Carlo, Monaco, where he moved at age 18';
    const window = bestClaimWindow(CHUNK, claim);
    expect(window).not.toBeNull();
    const highlighted = CHUNK.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('Monte Carlo');
  });

  it('returns null when the claim has no support in the passage', () => {
    expect(
      bestClaimWindow(CHUNK, 'The quarterly cashflow statement showed unexpected derivative exposure')
    ).toBeNull();
  });

  it('returns null for claims too short to score', () => {
    expect(bestClaimWindow(CHUNK, 'He is.')).toBeNull();
  });

  it('finds a number-anchored fact past bracket-mangled lede text', () => {
    // The Wimbledon chip-3 regression: the supporting sentence shares only
    // "Wimbledon" (passage-common) and "1877" (the discriminative year)
    // with the claim — the old unweighted threshold rejected it and the
    // highlight fell back to the junk infobox prefix.
    const lede =
      '(7) Grand Slam Australian Open French Open Wimbledon US Open Last completed 2025 Wimbledon Ongoing 2026 Wimbledon The Wimbledon Championships , commonly called Wimbledon , [ c ] is a tennis tournament organised annually by the All England Lawn Tennis and Croquet Club. ' +
      'It is the oldest tennis tournament in the world and is widely regarded as the most prestigious. [ 1 ] [ 2 ] ' +
      'Wimbledon has been held since 1877 and is played on outdoor grass courts. ' +
      'It is the only tennis major still played on grass, the traditional surface.';
    const claim =
      'The Wimbledon Championships themselves began in 1877 — listed as "Founded 1877" in the infobox';
    const window = bestClaimWindow(lede, claim);
    expect(window).not.toBeNull();
    const highlighted = lede.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('held since 1877');
    expect(highlighted).not.toContain('Grand Slam Australian Open');
  });

  it('targets the clicked grief stage instead of the first claim from the same source', () => {
    const passage = [
      'Shock is an immediate numbing reaction to loss.',
      'Denial avoids the painful reality for a time.',
      'Bargaining dwells on what-if scenarios and feelings of guilt in an attempt to regain a sense of control.',
    ].join(' ');
    const claim =
      'Bargaining — Dwelling on what-if scenarios and feelings of guilt; an attempt to regain a sense of control';
    const window = bestClaimWindow(passage, claim);

    expect(window).not.toBeNull();
    const highlighted = passage.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('Bargaining');
    expect(highlighted).not.toContain('Shock');
  });
});

describe('citationWindowForClaim', () => {
  it('preserves an exact range that was validated by citation inspection', () => {
    const passage = [
      'Forty-eight teams began the 2026 FIFA World Cup.',
      'Now only four remain: France, Spain, England and defending champion Argentina.',
      'Structured page data',
      'contentMeta.adMeta.site_attribute: wiki_topics="Argentina;England;Spain;France;2026_FIFA_World_Cup"',
    ].join('\n');
    const metadataIndex = passage.indexOf('contentMeta');
    const window = citationWindowForClaim(
      passage,
      'The four remaining semi-finalists at the 2026 FIFA World Cup are France, Spain, England, and Argentina',
      { index: metadataIndex, length: passage.length - metadataIndex },
    );

    expect(window).not.toBeNull();
    const highlighted = passage.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('site_attribute');
  });

  it('localizes the claim when no exact persisted range exists', () => {
    const passage = [
      'Forty-eight teams began the 2026 FIFA World Cup.',
      'Now only four remain: France, Spain, England and defending champion Argentina.',
      'Structured page data',
      'contentMeta.adMeta.site_attribute: wiki_topics="Argentina;England;Spain;France;2026_FIFA_World_Cup"',
    ].join('\n');
    const window = citationWindowForClaim(
      passage,
      'The four remaining semi-finalists at the 2026 FIFA World Cup are France, Spain, England, and Argentina',
      null,
    );

    expect(window).not.toBeNull();
    const highlighted = passage.slice(window!.index, window!.index + window!.length);
    expect(highlighted).toContain('only four remain');
    expect(highlighted).not.toContain('site_attribute');
  });
});

describe('claimFromPrecedingText', () => {
  it('takes the trailing bullet, stripping markers and markdown', () => {
    const text =
      '## Traditions\n- **Royal patronage** — the tournament has been patronised by the royal family since 1907 ';
    const claim = claimFromPrecedingText(text);
    expect(claim).toContain('Royal patronage');
    expect(claim).toContain('royal family since 1907');
    expect(claim).not.toContain('Traditions');
    expect(claim).not.toContain('**');
  });

  it('keeps multi-sentence bullets whole', () => {
    const text =
      '\n- The club was founded on 23 July 1868, originally as "The All England Croquet Club." Lawn tennis was added in 1876 ';
    const claim = claimFromPrecedingText(text);
    expect(claim).toContain('1868');
    expect(claim).toContain('Lawn tennis was added in 1876');
  });

  it('returns null for fragments too short to score', () => {
    expect(claimFromPrecedingText('Also, ')).toBeNull();
  });
});
