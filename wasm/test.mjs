// `just wasm`: the WASM build behind the JavaScript host says what the native one does.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { run } from './lunitte.mjs';

const wasm = await WebAssembly.compile(await readFile(process.argv[2]));
const text = (s) => new TextEncoder().encode(s);

async function lunitte(args, files) {
  let out = '', err = '';
  const done = await run(wasm, args, {
    files,
    stdout: (s) => (out += s),
    stderr: (s) => (err += s),
  });
  return { ...done, out, err };
}

const program = `
use std::Directory;

fn main(args: []Path) -> void ! IoError
    with cap::read(args[0])
{
    let dir = try Directory::open(args[0]);
    for entry in try dir.walk() {
        emit entry;
    }
}
`;
const walk = await lunitte(['run', 'p.lun', 'd'], {
  'p.lun': text(program),
  'd/b.txt': text('b'),
  'd/sub/a.txt': text('aa'),
});
assert.equal(walk.code, 0, walk.err);
assert.match(walk.out, /b\.txt[\s\S]*a\.txt/);

// A PNG whose signature lost its carriage return.
const header = new Uint8Array([0x89, 80, 78, 71, 10, 26, 10, 0, 0, 0, 0, 13, 73, 72, 68, 82]);
const patched = await lunitte(['run', 'patch.lun', 'image.png'], {
  'patch.lun': await readFile(new URL('../examples/patch_header.lun', import.meta.url)),
  'image.png': header,
});
assert.equal(patched.code, 0, patched.err);
assert.notDeepEqual(patched.read('image.png'), header);
assert.equal(header[0], 0x89, "the caller's bytes are left alone");

const bad = await lunitte(['check', 'bad.lun'], { 'bad.lun': text('fn main() { emit x; }') });
assert.equal(bad.code, 2);
assert.match(bad.err, /^error\[E1004\]: .*\n  --> bad\.lun:1:\d+\n/);

const inspected = await lunitte(['inspect', 'text.lun', 'Text', 'a.txt'], {
  'text.lun': await readFile(new URL('../formats/text.lun', import.meta.url)),
  'a.txt': text('hello\n'),
});
assert.equal(inspected.code, 0, inspected.err);

const built = await lunitte(['build', 'p.lun'], { 'p.lun': text('fn main() {}') });
assert.equal(built.code, 2);
assert.match(built.err, /not available in WebAssembly/);

const untidy = text('fn main() {\nemit 1;\n}\n');
const formatted = await lunitte(['fmt', 'p.lun'], { 'p.lun': untidy });
assert.equal(formatted.code, 0, `ERR ${formatted.err}`);
assert.equal(new TextDecoder().decode(formatted.read('p.lun')), 'fn main() {\n    emit 1;\n}\n');
assert.deepEqual(untidy, text('fn main() {\nemit 1;\n}\n'), "the caller's bytes are left alone");

console.log('ok: the WASM host');
