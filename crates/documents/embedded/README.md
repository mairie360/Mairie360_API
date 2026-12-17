# Embedded document templates

Fallback copy of the templates repository (`mairie360/Templates`), compiled into the binary
(MAIR-1275): the API renders with it until a bundle could be read from the templates bucket, and
for any document the bucket does not hold. Same layout as the repository and the published
bundle (`manifest.json`, `templates/<document>/{template.typ,schema.json,example.json}`,
`fonts/`, `assets/`). Keep it in step with the repository when a template changes; the bucket
always wins over it.
