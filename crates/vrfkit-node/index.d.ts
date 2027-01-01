import type { Buffer } from 'node:buffer';

export interface ReportOptions {
  /** Replace private metadata with null. Defaults to true. */
  redact?: boolean;
}

export interface VrfviewOptions {
  /** Integer from 0 to 1000. Default 12. Zero keeps every distinct timestamp. */
  sampleHz?: number;
  /** Return a deterministic gzip member. Defaults to false. */
  gzip?: boolean;
}

export interface ValidationResult {
  passed: boolean;
  verdict: 'passed' | 'failed' | 'no_content_blocks';
  /** JSON with the ReplayData block verdict and diagnostic counts. */
  report: string;
}

export function abiVersion(): number;
export function version(): string;
export function supportedBuilds(): string[];

/** Inspect metadata and physical chunk counts as a JSON string. */
export function inspectPath(path: string, options?: ReportOptions): Promise<string>;
export function inspectBytes(buf: Buffer | Uint8Array, options?: ReportOptions): Promise<string>;
/** Synchronous inspection blocks the calling JavaScript thread. */
export function inspectPathSync(path: string, options?: ReportOptions): string;
export function inspectBytesSync(buf: Buffer | Uint8Array, options?: ReportOptions): string;

export function validatePath(path: string, options?: ReportOptions): Promise<ValidationResult>;
export function validateBytes(buf: Buffer | Uint8Array, options?: ReportOptions): Promise<ValidationResult>;

/** Redacted gameplay v1 JSON, including a final LF. */
export function gameplayPath(path: string): Promise<string>;
export function gameplayBytes(buf: Buffer | Uint8Array): Promise<string>;

/** Public timeline JSON ending in LF. Use a comma-separated list, "all" (default, 23) or "everything" (34). */
export function timelinePath(path: string, categories?: string): Promise<string>;
export function timelineBytes(buf: Buffer | Uint8Array, categories?: string): Promise<string>;

/** Redacted vrfview v1 JSON bytes, optionally gzip compressed. */
export function toVrfviewPath(path: string, options?: VrfviewOptions): Promise<Buffer>;
export function toVrfviewBytes(buf: Buffer | Uint8Array, options?: VrfviewOptions): Promise<Buffer>;
