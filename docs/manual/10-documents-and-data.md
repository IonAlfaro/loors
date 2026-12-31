# 10. Documents and data

## Reading documents

`read_document` reads a workspace-relative `.pdf` (page markers; automatic OCR fallback), `.docx`, `.odt`, `.xlsx`, `.pptx`, `.epub`, `.csv`, `.txt`, `.md` or image (`.png`, `.jpg`, via OCR). `startPage`/`endPage` (0 = all) limit PDFs. `compare_documents` produces a structured redline diff of two documents. `knowledge_rag` indexes the same formats with exact citations (`[Page N · Section]`) and hybrid BM25 + embeddings search.

## Writing documents

- `create_excel`, `create_csv`: from a JSON array of objects (`columnKeys` selects columns). For a CSV that Excel opens in columns where the comma is the decimal mark (Spanish, most of Europe), set `separator` to `;`: numbers are then written as `1234,56`.
- `create_word`, `create_pdf`: from a JSON report `{title, sections:[{heading, paragraphs, table}]}`.
- Paths must be new and workspace-relative; existing files are never overwritten.

## Rows in an existing Excel

`excel_rows` edits a workbook someone keeps, such as a register of expenses or new hires. The first row of the sheet names the columns; the data is a JSON object or a list of them, with those names (upper or lower case). Without `keyColumn` every item is added after the last row. With it, a row whose key is already in the sheet is updated (only the values given) and the rest are added, so running the step again does not repeat them. A key that is a date is given as `2026-03-15`.

Only the changed cells are rewritten: styles, formulas, charts and other sheets stay. New rows take the look of the row above, and a table or filter that ends at the data grows with it. Nothing is written if a name is not a column, a key matches several rows, a target cell holds a formula, the table has a totals row, or the file is open in Excel or LibreOffice. Formulas of the row above are not copied down, and conditional formatting or validation ranges are not extended.

**OneDrive and SharePoint.** Set `connection` to a Microsoft 365 account ([integrations](07-integrations.md)) and `path` to the link of the workbook (open it, **Share → Copy link**). The file is downloaded, edited and uploaded back only if nobody changed it meanwhile; if they did, the rows are applied again to the new version. While someone has it open, Microsoft may refuse the upload and the step fails. Application (`client_credentials`) accounts need the `Files.ReadWrite.All` application permission. Not yet tried against a real Microsoft 365 account.

**Google Sheets.** With a Google account, `path` is the link to the sheet (or its id) and `sheet` names the tab. Only the cells given are written, as values: text starting with `=` stays text. New rows go after the last row with data. Google offers no version check, so two runs on the same sheet at the same time can overwrite each other. The account needs the Sheets API enabled in its Google project and the `https://www.googleapis.com/auth/spreadsheets` permission for sheets it did not create. Not yet tried against a real Google account.

`cloud_file` moves whole files between the workspace and OneDrive, SharePoint or Google Drive. Set `connection` to a Microsoft 365 or Google account and `path` to a link (**Share → Copy link**). With `operation: download`, the file is saved at `localPath` and the step outputs that path, so `read_document` or `excel_rows` can follow. With `upload`, `localPath` is a workspace file and `path` is the link to a folder: it goes in under its own name or `fileName`, replacing one of the same name. If the link is to a file, that file's content is replaced. The step outputs the link to open the uploaded file. Files up to 50 MiB; the workspace path cannot leave the workspace. Not yet tried against a real Microsoft 365 account.

With a Google account, `path` is also a link from Drive, Docs or Sheets (or just the file id). A Google Sheet, Doc or Slides file is downloaded as `.xlsx`, `.docx` or `.pptx` (Google limits exports to 10 MB); other Google file types cannot be downloaded. **Permission:** the default Google permission (`drive.file`) only lets Loors see files it created, so for files and folders that already exist the account needs the `https://www.googleapis.com/auth/drive` scope, which Google treats as restricted (fine inside your own organisation; a public app needs Google's review). Not yet tried against a real Google account.

## Word and Excel templates

Fill a document someone designed instead of generating one. Set `templatePath` (a `.docx` or `.xlsx` in the project); the JSON source must be an **object** and the output path must share the template's extension. Only text in the document XML is rewritten: styles, headers, footers, formulas, charts, images and all other parts are copied byte for byte.

| Placeholder | Meaning |
| :--- | :--- |
| `{{name}}`, `{{customer.address.city}}`, `{{lines.0.amount}}` | A value from the JSON (dotted path) |
| `{{name\|upper}}`, `{{name\|lower}}`, `{{total\|number}}` | Filters; `number` reads `1.234,56` or `1,234.56` and writes two decimals |
| `{{#each lines}}` in a Word table row | Repeats that row per item; inside use `{{item.field}}`, `{{item}}`, `{{index}}` (from 1) |

Word splits text into runs (`{{cus` `tomer}}`); Loors reassembles the placeholder and keeps the first run's formatting. Placeholders work in headers, footers and footnotes. In Excel a cell holding only `{{total|number}}` becomes a number; cells with formulas are never touched and the workbook recalculates on open. If the data lacks a value the template needs, **nothing is written** and the error lists the missing names (up to 20) unless `allowMissing` is on.

Not supported: images and logos, `{{#if}}`, nested-table loops, row loops in Excel. Open one real template in Word/Excel/LibreOffice before relying on it.

## PDF pages as images

For scans and layouts text extraction loses: `read_document` with `renderPages` renders pages to PNG for a vision model. `startPage`/`endPage` (max 100 pages), `dpi` (50–300, default 150), `pagesDir` (default `.loors/pages/<run id>`; each run writes to a new folder inside it and leaves the earlier ones). Output: a JSON list of image paths in page order.

Typical chain: `read_document` (render) → `for_each` (`itemsSource` = `{{node:<id>}}`, leaving by `each`) → model node with `imagePath` = `{{item}}` and a prompt asking for fields → `json_validator` with `rules`. It runs `pdftoppm` (Poppler) as an external program: install `poppler-utils` (included in the container image) or set `LOORS_PDFTOPPM`. The PDF must be under 100 MiB; rendering stops after 3 minutes.

## Value checks

A model can misread a document and sound sure, so what must be right is checked by code. `json_validator` takes `rules` (a JSON array). After the shape check, every rule runs; on any failure the node leaves by `invalid`, `{{judge_reason}}` and `{{stderr}}` list **every** failure, and the data stays in `{{custom_output}}` so a human gate with a form can show it for correction. Unreadable rules stop the run rather than check nothing.

```json
[
  {"field": "supplier.nif", "check": "spanish_id"},
  {"field": "iban", "check": "iban"},
  {"field": "date", "check": "date", "format": "dmy", "max": "2030-01-01"},
  {"check": "sum", "fields": ["base", "iva"], "equals": "total", "tolerance": 0.01},
  {"field": "currency", "check": "enum", "values": ["EUR", "USD"]},
  {"field": "po", "check": "regex", "pattern": "^PO-\\d{4}$", "optional": true}
]
```

| Check | Passes when |
| :--- | :--- |
| `required` | present and not empty |
| `spanish_id`, `nif`, `nie`, `cif` | the control letter or digit is right (`spanish_id` accepts any) |
| `tax_id` | A company/person tax id for `country` (ISO code): `ES` (NIF/NIE/CIF), `US` (SSN or EIN), `FR` (SIREN/SIRET with Luhn, or VAT), `DE` (USt-IdNr format), `GB` (VAT format), `MX` (RFC format), `BR` (CPF/CNPJ with both check digits). Another country is refused when the rules are read |
| `pack` | A format defined by the administrator in `rule-packs.json` (below) |
| `ssn` | US Social Security Number (`123-45-6789`; no 000, 666, 9xx area, 00 group or 0000 serial) |
| `ein` | US Employer Identification Number (`12-3456789`, assigned prefix) |
| `us_routing` | ABA routing number (nine digits, 3-7-1 checksum) |
| `us_zip`, `us_phone`, `us_state` | ZIP or ZIP+4; North American phone number; two-letter USPS state/DC/territory code |
| `iban` | 15–34 characters and mod-97 |
| `luhn` | card-style digits (8+) pass Luhn |
| `date` | real date in `format` `iso` (default), `dmy`, `mdy`; optional `min`/`max` |
| `number`, `range` | parses `1234.56`, `1.234,56`, `1,234.56`, `€ 12,5`; `range` takes `min`/`max` |
| `regex`, `enum`, `email` | pattern, one of `values` (case-insensitive), looks like an address |
| `sum` | `fields` add up to the field named in `equals` within `tolerance` (default 0.01) |

`field` is a dotted path; a missing value fails unless `"optional": true`; `message` overrides the text. A valid NIF, SSN, EIN or IBAN is well formed, not proof it exists. For US documents use `"format": "mdy"` on dates; numbers such as `1,234.56` and `$ 12.5` are read as written.

### Rule packs: any country

For a country or identifier Loors does not know, the administrator describes it in `<data dir>/rule-packs.json`, so no new release is needed. Use it with `{"field": "supplier.rfc", "check": "pack", "name": "mx_rfc"}`.

```json
{ "mx_rfc":  { "regex": "^[A-ZÑ&]{3,4}\d{6}[A-Z0-9]{3}$", "message": "Not a valid RFC" },
  "us_aba":  { "regex": "^\d{9}$", "checksum": "weighted", "weights": [1, 7, 3], "modulus": 10 },
  "card16":  { "regex": "^\d{16}$", "checksum": "luhn", "strip": " -" } }
```

`strip` lists characters removed first (default space, `-`, `.`, `/`); the text is upper-cased; `regex` must match what is left; `checksum` is `none`, `luhn` or `weighted` (each digit times `weights`, counted from the right and repeated, summed; must be divisible by `modulus`, default 10). A rule naming a pack that does not exist stops the run before it starts, so a typo never lets bad data through. Dates (`format` `iso`, `dmy`, `mdy`), numbers (`1.234,56` and `1,234.56`) and IBAN work for any country.

## Knowledge: local and external

`knowledge_rag` modes: `hybrid` (BM25 + embeddings), `tree`, `rag` and **`external`**.

**External** searches the company's own service. Set `"mode": "external"` and a `collection`. Collections are declared by the administrator in `<data dir>/rag-collections.json`, so workflow authors cannot point the server at arbitrary addresses:

```json
[ { "name": "policies", "provider": "meilisearch", "url": "https://search.corp.local:7700", "index": "policies",
    "apiKeyEnv": "MEILI_KEY", "allow": ["studio:*", "token:ops-*"],
    "textField": "body", "sourceField": "file", "filter": "dept = 'sales'" } ]
```

- `provider`: `meilisearch`, `qdrant`, `opensearch` (also Elasticsearch). `textField`/`sourceField` accept dotted paths; `filter` is sent with every query in the provider's syntax.
- `allow`: who may query — `*`, an exact name, or a prefix ending in `*`, matched against whoever started the run (`studio:<user>`, token id, `local`). Empty allows nobody. Access is per collection, not per document.
- Auth: `connection` (OAuth; its `allowedHosts` must include the service) or `apiKeyEnv` (Bearer by default; `api-key` for Qdrant; `apiKeyHeader` overrides).
- **Qdrant needs `embeddings`** (`url`, `model`, optional `connection`/`apiKeyEnv`): any OpenAI-compatible endpoint; it must be the model the documents were indexed with.
- Same protections as the HTTP node (no redirects, private addresses refused unless `allowPrivateNetwork`), 20 s timeout, 4 MiB answer limit. The result goes to `{{rag_context}}`.

Verified against real Meilisearch, Qdrant and OpenSearch containers. Not covered: ingestion into the service (use its tooling), per-document permissions, pgvector, PII filtering of retrieved passages.
