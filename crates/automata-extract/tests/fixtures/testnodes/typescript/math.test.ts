/** Fixture workspace: a Node suite with one case that calls and one that does not. */

export function greet(): string {
  return "hi";
}

describe("math", () => {
  it("through a call", () => {
    expect(greet()).toBe("hi");
  });

  it("reaches nothing", () => {
    expect(true).toBe(true);
  });
});
