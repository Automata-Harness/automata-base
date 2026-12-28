/** A client for the API, which it reaches only through `send`. */

import { Row, send } from "./api";

/** Submit rows as one comma-separated body. */
export function submit(rows: Row[]): number {
  return send(rows.map((row) => row.key).join(","));
}
