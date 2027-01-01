# API clients from a network capture

Source: `golden.har`
Language: TypeScript

Each client was written from the shapes a network capture observed. It holds no recorded body value, cookie or credential, and was not called against the live site. It covers only the requests in the capture.

1 static-file operation(s) (pages, scripts, styles, images, fonts and media) were skipped; set `include_static` to keep them.

## Clients

- `api.one.test`: `clients/api.one.test/client.ts` (6 operation(s), 8 recorded request(s)). Setup and operations: `clients/api.one.test/README.md`.
