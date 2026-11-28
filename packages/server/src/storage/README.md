# File storage

The server keeps bytes beside the database. An in-memory database gets a
temporary storage folder owned by the server.

```text
storage/
├── files/<file id>.blob
└── uploads/<upload id>.part
```

The coordinator owns two tables in `tokamak.host`. `storage_files` stores the
file id, owning plugin and field, optional path and name, MIME type, size,
lowercase hex SHA-256 and creation time. `storage_uploads` stores the upload id,
target plugin and field, optional path and name, size limit and accepted MIME
patterns, received and expected lengths, creation time, state, and upload token
hash. Both tables index the plugin; a unique index on (plugin, path) applies to
named paths only. Prefix listing returns named files in path order.

Rust opens an upload and receives a `POST /storage/uploads/<token>` URL. File
ids and upload tokens are independent, random 128-bit values. Only the token
hash is stored; the token expires after one hour. POST streams the body to disk
and stops when the limit is exceeded. The first bytes determine the type; if
they are unrecognized, the server uses the request's Content-Type or
`application/octet-stream`. A declared file name is used only if the caller
didn't supply one. The file is moved into place before its record is committed
and the upload record is removed. A failed commit removes the moved bytes.
An interrupted request keeps its part and updates the open upload's record.
Write errors mark the upload failed. There is no automatic cleanup or resume
endpoint yet.

`GET` and `HEAD /storage/files/<id>` require only the link. Downloads stream
immutable bytes, support a single byte range, and carry the stored MIME type
and file name and a hash-based ETag. Both routes use the server's browser
origin rules. Deleting a file or removing a plugin unlinks the corresponding
bytes after the metadata is deleted.
