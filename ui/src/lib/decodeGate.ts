export const MAX_DECODE_QUEUE = 8;
const FAILURES_BEFORE_SOFTWARE = 3;
const FAILURES_BEFORE_GIVING_UP = 6;

export type Admission = 'decode' | 'skip' | 'resync';

export class DecodeGate {
  private waiting = true;
  private failures = 0;

  get preferSoftware(): boolean {
    return this.failures >= FAILURES_BEFORE_SOFTWARE;
  }

  get exhausted(): boolean {
    return this.failures >= FAILURES_BEFORE_GIVING_UP;
  }

  admit(isKey: boolean, queued: number): Admission {
    if (isKey) {
      this.waiting = false;
      return 'decode';
    }
    if (this.waiting) return 'skip';
    if (queued > MAX_DECODE_QUEUE) {
      this.waiting = true;
      return 'resync';
    }
    return 'decode';
  }

  failed(): void {
    this.failures += 1;
    this.waiting = true;
  }

  decoded(): void {
    this.failures = 0;
  }

  restart(): void {
    this.waiting = true;
  }

  reset(): void {
    this.waiting = true;
    this.failures = 0;
  }
}
