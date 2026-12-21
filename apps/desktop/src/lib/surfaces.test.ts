import { describe, expect, it } from 'vitest';
import {
  DEFAULT_SURFACE_ID,
  fromBackendSurfaceId,
  getEnabledSurfaceDefinitions,
  normalizeSurfaceId,
  toBackendSurfaceId,
} from './surfaces';

describe('surfaces', () => {
  it('maps frontend and backend ids consistently', () => {
    expect(toBackendSurfaceId('workroom')).toBe('workroom');
    expect(toBackendSurfaceId('workbench')).toBe('workbench');
    expect(fromBackendSurfaceId('workbench')).toBe('workbench');
    expect(fromBackendSurfaceId('grounded_research')).toBe('workroom');
    expect(fromBackendSurfaceId('knowledge')).toBe('workroom');
    expect(fromBackendSurfaceId('knowledge_lm')).toBe('workroom');
    expect(fromBackendSurfaceId('local_coding')).toBe('workroom');
    expect(fromBackendSurfaceId('cody')).toBe('workroom');
  });

  it('shows Workroom and Workbench as enabled top-level surfaces', () => {
    expect(getEnabledSurfaceDefinitions(null).map((surface) => surface.id)).toEqual([
      'workroom',
      'workbench',
    ]);
  });

  it('keeps Grounded Research and legacy surface ids folded into Workroom', () => {
    const settings = {
      extensions: {
        surfaceWorkroom: false,
        surfaceWorkbench: true,
      },
    };

    expect(getEnabledSurfaceDefinitions(settings).map((surface) => surface.id)).toEqual([
      'workroom',
      'workbench',
    ]);
    expect(normalizeSurfaceId('local_coding', settings)).toBe(DEFAULT_SURFACE_ID);
    expect(normalizeSurfaceId('knowledge', settings)).toBe(DEFAULT_SURFACE_ID);
    expect(normalizeSurfaceId(null, settings)).toBe(DEFAULT_SURFACE_ID);
  });

  it('falls back to the default surface when every toggle is off', () => {
    const settings = {
      extensions: {
        surfaceWorkroom: false,
        surfaceWorkbench: false,
      },
    };

    expect(getEnabledSurfaceDefinitions(settings).map((surface) => surface.id)).toEqual([
      DEFAULT_SURFACE_ID,
    ]);
    expect(normalizeSurfaceId('knowledge', settings)).toBe(DEFAULT_SURFACE_ID);
  });
});
