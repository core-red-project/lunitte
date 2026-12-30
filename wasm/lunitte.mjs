// Runs `lunitte.wasm`, the command line built for `wasm32-wasip1`, anywhere
// JavaScript runs. This is the WASM host: the WASI calls it imports, over files
// kept in memory, in a `File` or `Blob`, or in an OPFS sync access handle.
//
// Reading a `Blob` and OPFS are synchronous only in a Web Worker: run it there.

const E = { ok: 0, badf: 8, exist: 20, inval: 28, isdir: 31, noent: 44, nosys: 52, notdir: 54, rofs: 69 };
const DIRECTORY = 3, REGULAR = 4, CHARACTER = 2;
const CREAT = 1, ONLY_DIRECTORY = 2, EXCL = 4, TRUNC = 8;

function bytes(initial) {
  let data = initial, size = initial.length;
  // The bytes are the caller's until the first change.
  const own = () => {
    if (data === initial) data = initial.slice();
  };
  const room = (end) => {
    if (end <= data.length) return;
    const wider = new Uint8Array(Math.max(end, data.length * 2));
    wider.set(data.subarray(0, size));
    data = wider;
  };
  return {
    size: () => size,
    read(at, into) {
      const part = data.subarray(Math.min(at, size), Math.min(at + into.length, size));
      into.set(part);
      return part.length;
    },
    write(at, from) {
      own();
      room(at + from.length);
      data.set(from, at);
      size = Math.max(size, at + from.length);
    },
    truncate(to) {
      own();
      room(to);
      data.fill(0, to);
      size = to;
    },
    contents: () => data.subarray(0, size),
  };
}

function blob(source) {
  const reader = new FileReaderSync();
  return {
    size: () => source.size,
    read(at, into) {
      const part = new Uint8Array(reader.readAsArrayBuffer(source.slice(at, at + into.length)));
      into.set(part);
      return part.length;
    },
  };
}

function syncHandle(handle) {
  return {
    size: () => handle.getSize(),
    read: (at, into) => handle.read(into, { at }),
    write(at, from) {
      for (let done = 0; done < from.length; ) {
        const n = handle.write(from.subarray(done), { at: at + done });
        if (n === 0) throw new Error('the file system is full');
        done += n;
      }
    },
    truncate: (to) => handle.truncate(to),
    contents() {
      const all = new Uint8Array(handle.getSize());
      handle.read(all, { at: 0 });
      return all;
    },
  };
}

function adapt(file) {
  if (file instanceof Uint8Array) return bytes(file);
  if (typeof file.getSize === 'function') return syncHandle(file);
  return blob(file);
}

/** `a/./b/../c` to `a/c`, or null when it leaves the root. */
function normal(path) {
  const parts = [];
  for (const part of path.split('/')) {
    if (part === '..') {
      if (parts.pop() === undefined) return null;
    } else if (part !== '' && part !== '.') {
      parts.push(part);
    }
  }
  return parts.join('/');
}

class Exit {
  constructor(code) {
    this.code = code;
  }
}

/**
 * Runs `lunitte <args>`.
 *
 * `wasm` is the module or its bytes. `files` maps relative paths to a
 * `Uint8Array`, a `Blob` (read only) or an OPFS `FileSystemSyncAccessHandle`.
 * Returns the exit code and `read(path)`, the bytes of a file afterwards.
 */
export async function run(wasm, args, { files = {}, stdout = () => {}, stderr = () => {} } = {}) {
  const tree = new Map(Object.entries(files).map(([path, file]) => [normal(path), adapt(file)]));
  const isDirectory = (path) =>
    path === '' || [...tree.keys()].some((name) => name.startsWith(`${path}/`));
  const output = (sink) => {
    const decoder = new TextDecoder();
    return (chunk) => sink(decoder.decode(chunk, { stream: true }));
  };
  const open = new Map([
    [0, { stream: () => {} }],
    [1, { stream: output(stdout) }],
    [2, { stream: output(stderr) }],
    [3, { directory: '' }],
  ]);
  let next = 4, memory;

  const view = () => new DataView(memory.buffer);
  const slice = (at, length) => new Uint8Array(memory.buffer, at, length);
  const text = (at, length) => new TextDecoder().decode(slice(at, length).slice());
  const vectors = (at, count) =>
    Array.from({ length: count }, (_, i) =>
      slice(view().getUint32(at + 8 * i, true), view().getUint32(at + 8 * i + 4, true)));
  const strings = (list) => list.map((s) => new TextEncoder().encode(`${s}\0`));
  const sizes = (list, count, total) => {
    view().setUint32(count, list.length, true);
    view().setUint32(total, strings(list).reduce((n, s) => n + s.length, 0), true);
    return E.ok;
  };
  const copy = (list, pointers, buffer) => {
    for (const string of strings(list)) {
      view().setUint32(pointers, buffer, true);
      slice(buffer, string.length).set(string);
      pointers += 4;
      buffer += string.length;
    }
    return E.ok;
  };
  const inode = (path) => [...tree.keys()].indexOf(path) + 1;
  const stat = (at, type, size, ino) => {
    slice(at, 64).fill(0);
    view().setBigUint64(at + 8, BigInt(ino), true);
    view().setUint8(at + 16, type);
    view().setBigUint64(at + 24, 1n, true);
    view().setBigUint64(at + 32, BigInt(size), true);
    return E.ok;
  };
  const statPath = (path, at) => {
    const file = tree.get(path);
    if (file) return stat(at, REGULAR, file.size(), inode(path));
    return isDirectory(path) ? stat(at, DIRECTORY, 0, 0) : E.noent;
  };
  const under = (fd, at, length) => {
    const base = open.get(fd)?.directory;
    return base === undefined ? null : normal(`${base}/${text(at, length)}`);
  };
  const list = ['lunitte', ...args];

  const wasi = {
    args_sizes_get: (count, total) => sizes(list, count, total),
    args_get: (pointers, buffer) => copy(list, pointers, buffer),
    environ_sizes_get: (count, total) => sizes([], count, total),
    environ_get: () => E.ok,
    clock_time_get(_id, _precision, at) {
      view().setBigUint64(at, BigInt(Date.now()) * 1_000_000n, true);
      return E.ok;
    },
    random_get(at, length) {
      for (let done = 0; done < length; done += 65536) {
        const part = new Uint8Array(Math.min(65536, length - done));
        crypto.getRandomValues(part);
        slice(at + done, part.length).set(part);
      }
      return E.ok;
    },
    proc_exit(code) {
      throw new Exit(code);
    },
    fd_prestat_get(fd, at) {
      if (fd !== 3) return E.badf;
      view().setUint32(at, 0, true);
      view().setUint32(at + 4, 1, true);
      return E.ok;
    },
    fd_prestat_dir_name(fd, at, length) {
      if (fd !== 3 || length < 1) return E.badf;
      slice(at, 1)[0] = '.'.charCodeAt(0);
      return E.ok;
    },
    path_open(dirfd, _follow, pathAt, length, flags, _rights, _inherited, _fdflags, opened) {
      const path = under(dirfd, pathAt, length);
      if (path === null) return E.noent;
      let file = tree.get(path);
      if (file && flags & CREAT && flags & EXCL) return E.exist;
      if (file && flags & ONLY_DIRECTORY) return E.notdir;
      if (!file && !isDirectory(path)) {
        if (!(flags & CREAT)) return E.noent;
        file = bytes(new Uint8Array(0));
        tree.set(path, file);
      }
      if (file && flags & TRUNC) {
        if (!file.truncate) return E.rofs;
        file.truncate(0);
      }
      open.set(next, file ? { file, path, at: 0 } : { directory: path });
      view().setUint32(opened, next++, true);
      return E.ok;
    },
    fd_close: (fd) => (open.delete(fd) ? E.ok : E.badf),
    fd_read(fd, at, count, done) {
      const entry = open.get(fd);
      if (!entry) return E.badf;
      if (entry.directory !== undefined) return E.isdir;
      let total = 0;
      for (const into of entry.file ? vectors(at, count) : []) {
        const n = entry.file.read(entry.at, into);
        entry.at += n;
        total += n;
        if (n < into.length) break;
      }
      view().setUint32(done, total, true);
      return E.ok;
    },
    fd_write(fd, at, count, done) {
      const entry = open.get(fd);
      if (!entry || entry.directory !== undefined) return E.badf;
      if (entry.file && !entry.file.write) return E.rofs;
      let total = 0;
      for (const from of vectors(at, count)) {
        if (entry.file) {
          entry.file.write(entry.at, from);
          entry.at += from.length;
        } else {
          entry.stream(from.slice());
        }
        total += from.length;
      }
      view().setUint32(done, total, true);
      return E.ok;
    },
    fd_seek(fd, offset, whence, result) {
      const entry = open.get(fd);
      if (!entry?.file) return E.badf;
      const base = [0, entry.at, entry.file.size()][whence];
      const to = base + Number(offset);
      if (base === undefined || to < 0) return E.inval;
      entry.at = to;
      view().setBigUint64(result, BigInt(to), true);
      return E.ok;
    },
    fd_datasync: (fd) => (open.has(fd) ? E.ok : E.badf),
    fd_filestat_get(fd, at) {
      const entry = open.get(fd);
      if (!entry) return E.badf;
      if (entry.stream) return stat(at, CHARACTER, 0, 0);
      return entry.file
        ? stat(at, REGULAR, entry.file.size(), inode(entry.path))
        : stat(at, DIRECTORY, 0, 0);
    },
    path_filestat_get(dirfd, _follow, pathAt, length, at) {
      const path = under(dirfd, pathAt, length);
      return path === null ? E.noent : statPath(path, at);
    },
    fd_readdir(fd, at, length, cookie, used) {
      const directory = open.get(fd)?.directory;
      if (directory === undefined) return E.badf;
      const prefix = directory === '' ? '' : `${directory}/`;
      const names = new Map();
      for (const path of [...tree.keys()].sort()) {
        if (!path.startsWith(prefix)) continue;
        const [name, ...deeper] = path.slice(prefix.length).split('/');
        names.set(name, deeper.length ? DIRECTORY : REGULAR);
      }
      const out = [];
      [...names].slice(Number(cookie)).forEach(([name, type], i) => {
        const encoded = new TextEncoder().encode(name);
        const entry = new Uint8Array(24 + encoded.length);
        const header = new DataView(entry.buffer);
        header.setBigUint64(0, cookie + BigInt(i + 1), true);
        header.setBigUint64(8, BigInt(inode(`${prefix}${name}`)), true);
        header.setUint32(16, encoded.length, true);
        header.setUint8(20, type);
        entry.set(encoded, 24);
        out.push(...entry);
      });
      // A full buffer, with the last entry cut, asks to be called again.
      const part = out.slice(0, length);
      slice(at, part.length).set(part);
      view().setUint32(used, part.length, true);
      return E.ok;
    },
    path_rename(fromFd, fromAt, fromLength, toFd, toAt, toLength) {
      const from = under(fromFd, fromAt, fromLength);
      const to = under(toFd, toAt, toLength);
      if (from === null || to === null || !tree.has(from)) return E.noent;
      tree.set(to, tree.get(from));
      tree.delete(from);
      return E.ok;
    },
  };

  const module = wasm instanceof WebAssembly.Module ? wasm : await WebAssembly.compile(wasm);
  // What only `fetch` and `update` ask for, such as making directories, fails.
  for (const { name } of WebAssembly.Module.imports(module)) wasi[name] ??= () => E.nosys;
  const instance = await WebAssembly.instantiate(module, { wasi_snapshot_preview1: wasi });
  memory = instance.exports.memory;
  let code = 0;
  try {
    instance.exports._start();
  } catch (error) {
    if (!(error instanceof Exit)) throw error;
    code = error.code;
  }
  return { code, read: (path) => tree.get(normal(path))?.contents?.() };
}
