# File storage

The server keeps bytes beside the database. An in-memory database gets a
temporary storage folder owned by the server.

```text
storage/
├── files/<file id>.blob
└── uploads/<upload id>.part
```

The coordinator owns two tables in `tokamaq.host`. `storage_files` stores the
file id, owning plugin and field, optional path and name, MIME type, size,
lowercase hex SHA-256 and creation time. `storage_uploads` stores the upload id,
target plugin and field, optional path and name, size limit and accepted MIME
patterns, received and expected lengths, creation time, state, and upload token
hash. Both tables index the plugin; a unique index on (plugin, path) applies to
named paths only. Prefix listing returns named files in path order.

Rust opens an upload and returns a bearer URL. File IDs and upload tokens are
independent, random 128-bit values. Only the token hash is stored. The file ID
is reserved when the upload opens so the Runner can look up a completed file
through its plugin-scoped record API if the final HTTP response is lost.

| Request to `/storage/uploads/<token>`                                                                                                                 | Response                                                                                                                                      |
| ----------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| `POST` the whole file or its first part. Set `Upload-Length` to the total when sending only a part; otherwise the total defaults to `Content-Length`. | `200 {"id":"…"}` if complete, or `204` with the new `Upload-Offset`.                                                                          |
| `HEAD` to look up progress.                                                                                                                           | `204` with `Upload-Offset` (the bytes in the part file) and `Upload-Length` when known.                                                       |
| `PATCH` with `Upload-Offset` and the next bytes.                                                                                                      | `204` with the new offset, `200 {"id":"…"}` if complete, or `409` with the current offset if the offset is wrong or another writer is active. |

If a connection breaks, ask for the offset and send only the remaining bytes.
For a chunked upload without a declared total, a request that reaches a clean
end completes the file. The first POST must arrive within one hour of opening.
Once started, an upload accepts HEAD and PATCH for 24 hours from opening.
Expired upload records and any parts remain until removed. Unknown or completed uploads
return `404` on HEAD or PATCH and `410` on POST. A second POST cannot replace an
existing part, and PATCH cannot start an unopened upload.

The server reads the entire finished part to compute its SHA-256 and uses the
first bytes to determine the type. If the type is unrecognized, it uses the
initial request's Content-Type or `application/octet-stream`. The initial
request's file name is used only if the caller didn't supply one. The file is
moved into place before the file record is committed and the upload record is
removed. A failed commit removes the moved bytes. An upload that exceeds a size
limit (`413`) or fails the type check (`415`) cannot be resumed (`410`).

- `tokamaq-server storage uploads` prints one line per unfinished upload:
  plugin, field, path, received bytes, total length, opening time (Unix
  milliseconds), and state. A dash means no path or no known length.
- `tokamaq-server storage uploads --remove` removes those records and their
  parts, cancels any active writers, and prints the count. It leaves published
  files alone. There is no automatic cleanup.

The commands use the running local server's discovery and credential, like
`plugin list`. `TOKAMAQ_SERVER_DIR` selects the local directory. If there is no
discovery file, they open that directory's stopped `store` database directly.
For a stopped standalone server or stale discovery, run
`tokamaq-server --data <database-path> storage uploads [--remove]`. A running
standalone server without local discovery must be stopped first.

`GET` and `HEAD /storage/files/<id>` require only the link. Downloads stream
immutable bytes, support a single byte range, and carry the stored MIME type
and file name and a hash-based ETag. Both routes use the server's browser
origin rules. Deleting a file or removing a plugin unlinks the corresponding
bytes after the metadata is deleted.
