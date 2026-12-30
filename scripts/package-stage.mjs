import fs from 'node:fs';
import path from 'node:path';

// Build outputs are trusted inputs, but their permission bits depend on the
// builder's umask. Normalize only newly created staging copies; never chmod
// the original output or weaken the installed manifest's mode checks.
export function copyPackageFile(src, dst, mode = 0o644) {
  if (!fs.lstatSync(src).isFile()) throw new Error('Package input must be an ordinary file');
  fs.mkdirSync(path.dirname(dst), {recursive:true, mode:0o755});
  fs.copyFileSync(src, dst, fs.constants.COPYFILE_EXCL);
  fs.chmodSync(dst, mode);
}

export function copyStaticExport(src, dst) {
  if (!fs.lstatSync(src).isDirectory()) throw new Error('Static export input must be an ordinary directory');
  fs.mkdirSync(dst, {mode:0o755});
  fs.chmodSync(dst, 0o755);
  for (const entry of fs.readdirSync(src, {withFileTypes:true})) {
    const source = path.join(src, entry.name), target = path.join(dst, entry.name);
    if (entry.isDirectory()) copyStaticExport(source,target);
    else if (entry.isFile()) copyPackageFile(source,target);
    else throw new Error('Static export contains a link or unsupported file type');
  }
}
