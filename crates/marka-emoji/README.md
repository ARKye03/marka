# marka-emoji

Emoji with English and Spanish names and keywords, and the search behind the runner's `:emo` mode.

## Data

`data/emoji.tsv` has one emoji per line: emoji, English name, Spanish name, English keywords, Spanish keywords (joined with `|`). Skin tone variants are left out.

It is built from Unicode data, under the [Unicode License](data/LICENSE-UNICODE):

- [emoji-test.txt](https://unicode.org/Public/emoji/latest/emoji-test.txt): the emoji and their order
- [cldr-json](https://github.com/unicode-org/cldr-json): names and keywords

## Regenerate

```sh
tmp=$(mktemp -d)
cldr=https://raw.githubusercontent.com/unicode-org/cldr-json/main/cldr-json
curl -fLo $tmp/emoji-test.txt https://unicode.org/Public/emoji/latest/emoji-test.txt
for l in en es; do
  curl -fLo $tmp/$l.json $cldr/cldr-annotations-full/annotations/$l/annotations.json
  curl -fLo $tmp/$l-derived.json $cldr/cldr-annotations-derived-full/annotationsDerived/$l/annotations.json
done
cargo run -p marka-emoji --example generate -- \
  $tmp/{emoji-test.txt,en.json,en-derived.json,es.json,es-derived.json} crates/marka-emoji/data/emoji.tsv
```
