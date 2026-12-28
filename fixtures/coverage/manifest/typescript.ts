// The public surface is what this module exports.
export function open(path: string): Handle {
  return path;
}

export async function close(): Promise<void> {}

export class Kernel {
  wait(): void {}
  private tick(): void {}
}

export const DEFAULT_LANES = 4;

export interface Config {
  lanes: number;
}

export enum Mode {
  Fast,
  Safe,
}

export type Handle = string;

export { open as openPath };

export default function boot(): void {}

function hidden(): void {}
