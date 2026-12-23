# vCard

Contacts, versions 2.1, 3.0 (RFC 2426) and 4.0 (RFC 6350), read and written
by `src/io/vcard`, the content lines shared with iCalendar in
`src/io/contentline.rs`. A file may hold several cards.

## Reading

Folded lines are unfolded (2.1 keeps the space it folds at), quoted-printable
and base64 (indented or not) are read, and each value is decoded by its
`CHARSET`, else as UTF-8, else as Japanese or Windows-1252 (reported). UTF-16
files are read by their byte-order mark. Text is unescaped; `N` and `ADR` are
split into components and their lists, `ORG`, `GENDER` and `CLIENTPIDMAP`
into components, `NICKNAME` and `CATEGORIES` into lists; every other value,
photos included, is kept as written. RFC 6868 escapes in parameters are read.

A file with no card, or that ends inside one, is refused. Lines that are not
properties, or are outside a card, are dropped (reported).

## JSON

An array of cards, each:

    {"version": "3.0", "properties": [
      {"group": "item1", "name": "TEL", "params": {"TYPE": ["HOME", "VOICE"]},
       "value": "+1 555 1212"}]}

`group` and `params` are left out when empty; a parameter with one value is a
string. A structured value is an array of components, a component a string or
an array; a 2.1 `AGENT` card is an object. Nothing of a property is lost, and
`json-to-vcf` writes it back in the card's version (3.0 if it names none).

## CSV and TSV

A row a card, under these columns:

`Full Name`, `Family Name`, `Given Name`, `Middle Name`, `Prefix`, `Suffix`,
`Nickname`, `Organization`, `Department`, `Title`, `Role`, `Birthday`,
`Anniversary`, `Note`, `Categories`, then `Email N`, `Email N Type`,
`Phone N`, `Phone N Type`, `Address N Type`, `Address N PO Box`,
`Address N Extended`, `Address N Street`, `Address N City`,
`Address N Region`, `Address N Postal Code`, `Address N Country`, `URL N`,
`URL N Type`.

There are as many numbered groups as the card with the most needs (at least
one email, phone and address; at most 32). A type is the `TYPE` values joined
by commas, with `pref` for a preferred one, or the group's `X-ABLabel`.
Nicknames and categories are joined by `;`, further units of `ORG` after the
first by `; ` in `Department`, several names in one part by `,`.

Lost, and reported by name with how many cards had it: photos and every other
property, a second name, title, note and the like, parameters other than
`TYPE` and `PREF`, groups, and nested cards.

Reading rows back writes 3.0 cards. Headers are matched without case, and
`Name`, `First Name`, `Last Name`, `Company`, `Job Title`, `Notes`, `Email`,
`E-mail Address` and `Phone` are accepted too. `FN` is made from the name
parts, the organization, or the first email or phone. Other columns are
dropped (reported).

## Writing

CRLF, folded at 75 octets. A 2.1 card writes long or non-ASCII values as
quoted-printable UTF-8.

`.vcf` is also the genomics Variant Call Format's extension; only contacts
are read.

Tested in `tests/vcard.rs` against the examples of RFC 6350 and RFC 2426 and
a 2.1 card; no other vCard library was available to compare with.
