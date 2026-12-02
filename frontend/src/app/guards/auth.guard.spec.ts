import { safeReturnUrl } from './auth.guard';

describe('safeReturnUrl', () => {
  it('accepts in-app absolute paths', () => {
    expect(safeReturnUrl('/me')).toBe('/me');
    expect(safeReturnUrl('/me/games/g1/config?x=1')).toBe('/me/games/g1/config?x=1');
  });

  it('rejects open-redirect shapes', () => {
    expect(safeReturnUrl('https://evil.example/x')).toBe('/me');
    expect(safeReturnUrl('//evil.example')).toBe('/me');
    expect(safeReturnUrl('/\\evil.example')).toBe('/me');
    expect(safeReturnUrl('/x?next=http://evil.example')).toBe('/me');
    expect(safeReturnUrl('javascript:alert(1)')).toBe('/me');
  });

  it('rejects empty / missing values and the login page itself', () => {
    expect(safeReturnUrl(null)).toBe('/me');
    expect(safeReturnUrl(undefined)).toBe('/me');
    expect(safeReturnUrl('')).toBe('/me');
    expect(safeReturnUrl('/login')).toBe('/me');
    expect(safeReturnUrl('/login?returnUrl=/login', '/home')).toBe('/home');
  });
});
