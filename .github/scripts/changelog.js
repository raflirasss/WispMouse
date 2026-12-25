// Release notes from app/src/changelog.json (newest first, [{version, date, added, changed, removed, fixed}],
// each item {id, en}). Writes to $GITHUB_OUTPUT:
//   json - the entry of this version as JSON: tauri-action's releaseBody, so latest.json `notes` carries it and
//          the app shows it in its changelog (app/src/pages/update.ts parses it, plain text otherwise)
// and writes notes.md: the same entry as Markdown, for the GitHub release page (people, not the app).
// Usage: node changelog.js <version>
const fs = require("fs");
const version = process.argv[2];
const log = JSON.parse(fs.readFileSync("app/src/changelog.json", "utf8"));
const entry = log.find((e) => e.version === version);
const groups = [["added", "Added"], ["changed", "Changed"], ["removed", "Removed"], ["fixed", "Fixed"]];

let json, md;
if (entry) {
  json = JSON.stringify(entry);
  md = groups
    .filter(([k]) => entry[k] && entry[k].length)
    .map(([k, name]) => `### ${name}\n` + entry[k].map((it) => `- ${it.en || it.id}`).join("\n"))
    .join("\n\n");
} else {
  json = "See the commits since the previous version.";
}
md = "**Download:** `wispmouse_setup.exe` below (Windows 10/11). Already installed? Wispmouse updates itself." +
  (md ? "\n\n" + md : "");

fs.writeFileSync("notes.md", md + "\n");
const out = process.env.GITHUB_OUTPUT;
const delim = "CHANGELOG_" + Date.now();
fs.appendFileSync(out, `json<<${delim}\n${json}\n${delim}\n`);
console.log(entry ? `changelog entry for ${version}` : `no changelog entry for ${version}`);
