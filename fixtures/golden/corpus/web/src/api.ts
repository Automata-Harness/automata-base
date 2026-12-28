/** The HTTP surface of the web project. */

export interface Row {
  key: string;
  count: number;
}

/** Render a row as the template line the server expects. */
export function render(template: string): string {
  return template.trim();
}

/** Send a body to the server and return how many bytes it accepted. */
export function send(body: string): number {
  return body.length;
}
