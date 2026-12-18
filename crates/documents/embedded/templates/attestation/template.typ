// Attestation de formation (MAIR-1149, moteur de documents MAIR-1276).
//
// Une page A4 par formation terminée, dans l'ordre reçu. Les données arrivent en JSON dans
// `sys.inputs.data` (voir schema.json) ; l'API les formate déjà (date jj/mm/aaaa, durée).
// Les textes reçus sont affichés tels quels : une valeur JSON n'est jamais interprétée comme
// du code Typst.

#let data = json(bytes(sys.inputs.at("data")))

#set document(title: "Attestations de formation", author: "Mairie 360")
#set page(
  paper: "a4",
  margin: 0pt,
  background: {
    place(top + left, dx: 28pt, dy: 28pt, rect(width: 100% - 56pt, height: 100% - 56pt, stroke: 2pt))
    place(top + left, dx: 36pt, dy: 36pt, rect(width: 100% - 72pt, height: 100% - 72pt, stroke: 0.5pt))
  },
)
#set text(font: "DejaVu Sans", lang: "fr", size: 12pt, hyphenate: false)
#set par(leading: 0.6em)

#let attestation(entry) = {
  set align(center)
  v(78pt)
  text(size: 28pt, weight: "bold")[Attestation de formation]
  v(10pt)
  text(size: 12pt)[Mairie 360 - E-learning]
  v(66pt)
  text(size: 13pt)[Nous attestons que]
  v(16pt)
  text(size: 20pt, weight: "bold", (entry.first_name + " " + entry.last_name).trim())
  v(14pt)
  text(size: 13pt)[a suivi avec succès la formation]
  v(16pt)
  block(width: 100% - 144pt, text(size: 18pt, weight: "bold", entry.course_title))
  v(28pt)
  let category = entry.category
  if category != none and category.trim() != "" {
    text(size: 12pt, "Catégorie : " + category)
    v(6pt)
  }
  text(size: 12pt, "Durée de la formation : " + entry.duration)
  v(6pt)
  text(size: 12pt, "Formation terminée le " + entry.completed_on)
  place(
    bottom + left,
    dx: 72pt,
    dy: -84pt,
    text(size: 9pt)[Document généré automatiquement par la plateforme Mairie 360.],
  )
}

#for (index, entry) in data.attestations.enumerate() {
  if index > 0 { pagebreak() }
  attestation(entry)
}
