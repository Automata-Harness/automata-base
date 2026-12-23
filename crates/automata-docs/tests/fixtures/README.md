# Recorded docs.rs responses

These are cassettes, in the sense `SPEC.md` section 12 uses the word: bytes a
service actually sent, committed so the parser is tested against the encoding it
will meet and not against a fixture written to agree with the code.

They are test data only. Nothing in `automata-docs` reads this directory at run time,
the index under `.automata/index/` is still fetched fresh and gitignored (ADR-0010), and
no durable record points here.

## `serde-1.0.229.json.zst`

Recorded on 2026-11-21 from:

```
GET https://docs.rs/crate/serde/1.0.229/json
HTTP/2 200
content-type: application/zstd
content-disposition: attachment; filename="serde_1.0.229_x86_64-unknown-linux-gnu_latest.json.zst"
content-length: 117927
etag: "c233ceff974df477df00a06187d31378"
```

- Compressed size: 117 927 bytes.
- Decompressed size: 3 250 995 bytes; rustdoc `format_version` 61,
  `crate_version` 1.0.229.
- 1138 paths, of which 89 have `crate_id` 0; 1559 structured
  `inner.function.sig` objects and 0 string signatures.
- SHA-256 of the compressed bytes:
  `ef171279ad94e8d2c3ca0c814b3ee20ca351b8b180e33221916310f1845aebf7`.

The compression is the point: a parser that hands these bytes straight to
`serde_json` refuses the real document, so this file fails on that parser.

## Licence

serde 1.0.229 is dual-licensed `MIT OR Apache-2.0`. The published crate's
`Cargo.toml` records `license = "MIT OR Apache-2.0"` and ships `LICENSE-MIT` and
`LICENSE-APACHE`. The recorded bytes are the rustdoc JSON that docs.rs generated
from that crate's source, so the doc text inside them carries serde's licence;
the JSON envelope is rustdoc's, from the Rust project, also `MIT OR Apache-2.0`.

This is a recording of a service response kept as test data, not a
redistribution of serde's source. It is committed only because it passes ADR-0010
decision 6's test - it proves a real shape a hand-written fixture cannot - and
ADR-0010 decision 7 caps it: the compressed frame is 117 927 bytes, under the
1 MiB ceiling for a committed cassette.
