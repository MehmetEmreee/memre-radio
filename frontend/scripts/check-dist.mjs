// dist/ içinde dış http(s) adresi var mı? (W3C XML ad alanları hariç)
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const dist = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist');
const textFile = /\.(html|js|css|svg|json|webmanifest)$/;
const found = [];
let scanned = 0;

function walk(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path);
    else if (textFile.test(name)) {
      scanned += 1;
      for (const [url] of readFileSync(path, 'utf8').matchAll(/https?:\/\/[^\s"'`)<>\\]*/g)) {
        if (!url.startsWith('http://www.w3.org/')) found.push(`${path}: ${url}`);
      }
    }
  }
}

walk(dist);
if (found.length) {
  console.error(found.join('\n'));
  process.exit(1);
}
console.log(`Temiz: ${scanned} dosyada dış adres yok.`);
