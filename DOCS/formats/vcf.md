# vCard

Contacts, versions 2.1, 3.0 (RFC 2426) and 4.0 (RFC 6350), read into the value
tree and written from it by `src/io/contentline.rs`, the reader and writer
iCalendar shares; `src/io/vcard.rs` names the properties that are text or lists. A file may hold several cards.

## Reading

Folded lines are unfolded (2.1 keeps the space it folds at), quoted-printable
and base64 (indented or not) are read, and each value is decoded by its
`CHARSET`, else as UTF-8, else as Japanese or Windows-1252 (reported). UTF-16
files are read by their byte-order mark. Text is unescaped; `N` and `ADR` are
split into components and their lists, `ORG`, `GENDER` and `CLIENTPIDMAP`
into components, `NICKNAME` and `CATEGORIES` into lists; every other value,
photos included, is kept as written. RFC 6868 escapes in parameters are read,
and in text `\:` and `\"`, which Apple's and Google's exports write.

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

A row a card, under the headers of Google Contacts' import template
(support.google.com/contacts/answer/15147365), as its export
writes them (not tried with an account):

`Name Prefix`, `First Name`, `Middle Name`, `Last Name`, `Name Suffix`,
`Nickname`, `Organization Name`, `Organization Title`,
`Organization Department`, `Birthday`, `Event 1 - Label`, `Event 1 - Value`,
`Notes`, `Labels`, then `E-mail N - Label`, `E-mail N - Value`,
`Phone N - Label`, `Phone N - Value`, `Address N - Label`, `- PO Box`,
`- Extended Address`, `- Street`, `- City`, `- Region`, `- Postal Code`,
`- Country`, `Website N - Label`, `Website N - Value`.

Two are ours and not in the template: `Full Name` (first) and `Role`. A
card with a full name and no parts has it as its `First Name` too, since Google
takes names from the parts; not when it is only the organization's name, or
the email or phone that stood in for a name.

There are as many numbered groups as the card with the most needs (at least
one email, phone and address; at most 32), a preferred one first. A label is
Google's word (`Home`, `Work`, `Mobile`, `Work Fax`, ...) where the types are
one it has, else the types joined by commas, or the group's `X-ABLabel`; the
types every phone and email is by default (`VOICE`, `INTERNET`) are left out.
`Event 1` is the anniversary, or Apple's `X-ABDATE`. Dates are `1996-04-15` or
`--04-15`. Labels (`CATEGORIES`) are joined by ` ::: `, nicknames by `;`,
further units of `ORG` after the first by `; `, several names in one part by
`,`.

Lost, and reported by name with how many times: photos and every other
property, a second name, title, note and the like, parameters other than
`TYPE` and `PREF`, and nested cards. Groups are not named. What a card says of itself
(`REV`, `UID`, `PRODID`) is left out with a warning.

Reading rows back writes 3.0 cards. Headers are matched without case. Read
besides the above: every column of Microsoft's sample file for Outlook that
names a contact's name, company, department, job title, phones, faxes, business,
home and other address, emails, web page, birthday, anniversary, notes and
categories; Google's older names (`Given Name`, `E-mail 1 - Type`,
`Organization 1 - Name`, `Group Membership`); and plain ones (`Name`, `Company`,
`Title`, `Email`, `Phone`, `URL`). `Title` is the honorific in a table that has
`Job Title` too, as Outlook's has. A label of several words is written as an
`X-ABLabel`; several values in one cell (` ::: `) become several properties.
`FN` is made from the name parts, the organization, or the first email or
phone. A full name without parts (`Name,Phone`) goes into `N` whole, as the
given name: see below. Other columns are dropped (reported). For Outlook, whose import asks for
its own names, map the columns in its import dialog, or give it the `.vcf`.

### A full name without its parts

vCard 3.0 requires `N`, and `N:;;;;` beside a full `FN` is legal but poor.
Android takes `FN` when it is there (its `VCardEntry`), so nothing is lost
there. `vobject` reads the name as blank from `N`, and refuses to write a
card that has no `N`. Google Contacts takes a name from its parts, and KDE's
address book had the same complaint of Gmail and of phones: `FN` ignored, `N`
shown. Apple's and Outlook's programs were not tried; what is written of them
says the same (a contact that shows its number alone).

So `Yamada Taro` is written as `N:;Yamada Taro;;;`, whole and in the given
name:

- Not split. Where the parts lie, and which is the family's, a column called
  `Name` does not say: `Yamada Taro` is family first, `Maria del Carmen Ruiz`
  has two or three words of each, `Acme Ltd` has neither. A wrong split is a
  wrong fact, shown the wrong way round and sorted under the wrong word.
- The given name, not the family name. Shown family first or given first, one
  part is the same name; it sorts by its first letter either way. `vcf-to-csv`
  puts such a name under `First Name` already, so a card comes back from a
  table as it was.
- The organization's name standing alone as the full name, and an email or
  phone standing in for one, are no person's name: `N` stays empty.

A comma in such a name is part of it (`N:;Lee\, Ann;;;`), also when the
row has it as its first name too.

## Writing

CRLF, folded at 75 octets. A 2.1 card writes long or non-ASCII values as
quoted-printable UTF-8.

`.vcf` is also the genomics Variant Call Format's extension; only contacts
are read.

## Checked against

`vobject` 0.9.13 (`scripts/data-check`): the 19 files of ez-vcard's and
vobject's own tests, most of them address books' exports, the fixtures here and
15 cards made with it, every property holding every escape: 1,824 values, read from the files and from what we
write of them. What differs: `vobject` unescapes the properties kept as written
here (`URL`, `UID`, `X-` names), does not read `\:`, and splits lists of 2.1
cards, which have none, at commas.
