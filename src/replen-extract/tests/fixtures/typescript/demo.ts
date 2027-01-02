/** Fixture: a small TypeScript file for the extractor's golden outline. */
import { readFile } from "node:fs";

export const LIMIT = 10;

/** A counter that counts. */
export class Counter {
  private total: number = 0;

  constructor(private step: number) {}

  /** Adds one step. */
  bump(): void {
    this.total += this.step;
  }
}

export interface Shape {
  area(): number;
}

export type Pair = [number, number];

export enum Mode {
  Fast,
  Slow,
}

/** Adds two numbers. */
export function add(left: number, right: number): number {
  return left + right;
}

function helper(): void {}

const counter = new Counter(1);
counter.bump();
console.log(add(counter.total, LIMIT), readFile, helper);
