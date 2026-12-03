import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { CameraStore } from '../../stores';
import { ScaleTierComponent } from './scale-tier.component';

describe('ScaleTierComponent (shape-relative tiers)', () => {
  let camera: CameraStore;
  let tier: () => string;

  beforeEach(() => {
    TestBed.configureTestingModule({ providers: [provideZonelessChangeDetection()] });
    camera = TestBed.inject(CameraStore);
    camera.setViewport({ cssWidth: 1280, cssHeight: 720, dpr: 1 });
    const cmp = TestBed.createComponent(ScaleTierComponent).componentInstance;
    tier = () => cmp.tier();
  });

  function at(rMax: number, z: number): string {
    camera.setRMax(rMax);
    camera.jumpTo(0, 0, z);
    for (let i = 0; i < 800; i++) camera.stepFrame(0.016, null);
    return tier();
  }

  it('keeps the historical thresholds for the small galaxy', () => {
    expect(at(1000, 0)).toBe('galaxy');
    expect(at(1000, 0.9)).toBe('galaxy');
    expect(at(1000, 1)).toBe('region');
    expect(at(1000, 3.9)).toBe('region');
    expect(at(1000, 4)).toBe('system');
    expect(at(1000, 7.9)).toBe('system');
    expect(at(1000, 8)).toBe('planet');
    expect(at(1000, 15)).toBe('planet');
  });

  it('labels a colossal galaxy by physical depth, not raw zoom', () => {
    const R = 2_048_000;
    expect(at(R, 0)).toBe('galaxy');
    // All the intermediate zooms are "region" — stars are not resolved yet.
    expect(at(R, 1)).toBe('region');
    expect(at(R, 7)).toBe('region');
    expect(at(R, 12)).toBe('region');
    expect(at(R, 14.9)).toBe('region');
    // System / planet appear 11 levels later than in the small galaxy.
    expect(at(R, 15)).toBe('system');
    expect(at(R, 18.9)).toBe('system');
    expect(at(R, 19)).toBe('planet');
    expect(at(R, 26)).toBe('planet');
  });
});
