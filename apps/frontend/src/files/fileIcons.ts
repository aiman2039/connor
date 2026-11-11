/**
 * File and folder icons for the file tree, ported from Terminator's explorer
 * (`crates/app/src/icons/{mod,langs,lang_tables,file_tables}.rs`).
 * Coloured file-type icons: Material Icon Theme (MIT, `./langs/LICENSE`).
 * Fallback file icons and all folder icons: Lucide (ISC), by component name.
 */

/** Lucide icon names the tree draws (see `TreeIcon.tsx`). */
export type LucideName =
  | 'File'
  | 'FileArchive'
  | 'FileAxis3d'
  | 'FileBox'
  | 'FileBraces'
  | 'FileChartColumn'
  | 'FileCode'
  | 'FileCog'
  | 'FileDiff'
  | 'FileImage'
  | 'FileKey'
  | 'FileLock'
  | 'FileMusic'
  | 'FileSliders'
  | 'FileSpreadsheet'
  | 'FileTerminal'
  | 'FileText'
  | 'FileType'
  | 'FileVideoCamera'
  | 'Database'
  | 'Folder'
  | 'FolderOpen'
  | 'FolderCode'
  | 'FolderCheck'
  | 'FolderGit'
  | 'FolderX';

/** A coloured Material icon (`lang`, the SVG file stem) or a tinted Lucide icon. */
export type FileIcon = { kind: 'lang'; name: string } | { kind: 'lucide'; name: LucideName };

/** IntelliJ project-tree role of a folder; each role has its own colour. */
export type FolderRole = 'source' | 'test' | 'excluded' | 'plain';

type Table<T extends string> = ReadonlyArray<readonly [T, readonly string[]]>;

function index<T extends string>(table: Table<T>): Map<string, T> {
  const map = new Map<string, T>();
  for (const [icon, keys] of table) for (const key of keys) if (!map.has(key)) map.set(key, icon);
  return map;
}

/** Material icon by lowercased file name (`langs.rs` `by_name`). */
const LANG_NAMES: Table<string> = [
  ['babel', ['.babelrc', '.babelrc.json']],
  ['docker', ['.dockerignore', 'containerfile', 'dockerfile']],
  ['editorconfig', ['.editorconfig']],
  [
    'eslint',
    [
      '.eslintrc',
      '.eslintrc.cjs',
      '.eslintrc.js',
      '.eslintrc.json',
      '.eslintrc.yaml',
      '.eslintrc.yml',
      'eslint.config.js',
      'eslint.config.mjs',
      'eslint.config.ts',
    ],
  ],
  ['git', ['.gitattributes', '.gitignore', '.gitmodules', 'codeowners']],
  ['npm', ['.npmrc', 'bun.lock', 'bun.lockb', 'package-lock.json', 'package.json']],
  [
    'prettier',
    [
      '.prettierignore',
      '.prettierrc',
      '.prettierrc.cjs',
      '.prettierrc.json',
      '.prettierrc.yaml',
      '.prettierrc.yml',
      'prettier.config.cjs',
      'prettier.config.js',
      'prettier.config.mjs',
      'prettier.config.ts',
    ],
  ],
  ['markdown', ['agents.md', 'changelog', 'changelog.md', 'readme', 'readme.md']],
  ['document', ['authors', 'contributing', 'contributing.md', 'security', 'security.md', 'todo', 'unlicense']],
  ['rust', ['cargo.lock', 'cargo.toml']],
  ['cmake', ['cmakelists.txt']],
  ['php', ['composer.json', 'composer.lock']],
  ['license', ['copying', 'license', 'license.md', 'license.txt', 'notice']],
  ['gemfile', ['gemfile', 'rakefile']],
  ['go-mod', ['go.mod', 'go.sum']],
  ['python', ['pipfile', 'pipfile.lock', 'poetry.lock', 'pyproject.toml', 'requirements.txt', 'requirements-dev.txt']],
  ['pnpm', ['pnpm-lock.yaml', 'pnpm-workspace.yaml']],
  ['maven', ['pom.xml']],
  ['postcss', ['postcss.config.cjs', 'postcss.config.js', 'postcss.config.mjs', 'postcss.config.ts']],
  ['gradle', ['build.gradle', 'build.gradle.kts', 'settings.gradle', 'settings.gradle.kts']],
  ['tailwindcss', ['tailwind.config.cjs', 'tailwind.config.js', 'tailwind.config.mjs', 'tailwind.config.ts']],
  ['tsconfig', ['tsconfig.json']],
  ['vite', ['vite.config.js', 'vite.config.mjs', 'vite.config.ts', 'vitest.config.js', 'vitest.config.mjs', 'vitest.config.ts']],
  ['yarn', ['yarn.lock']],
  ['makefile', ['makefile']],
];

/** Material icon by lowercased extension (`lang_tables.rs`). Ruby has no bundled icon. */
const LANG_EXTENSIONS: Table<string> = [
  ['zip', ['7z', 'br', 'bz2', 'dmg', 'gz', 'iso', 'rar', 'tar', 'tar.bz2', 'tar.gz', 'tar.xz', 'tbz2', 'tgz', 'txz', 'xz', 'zip']],
  ['audio', ['aac', 'flac', 'm4a', 'mp3', 'ogg', 'opus', 'wav']],
  ['video', ['avi', 'm4v', 'mkv', 'mov', 'mp4', 'mpeg', 'mpg', 'webm']],
  ['image', ['avif', 'bmp', 'gif', 'heic', 'ico', 'jpeg', 'jpg', 'png', 'tif', 'tiff', 'webp']],
  ['adobe-illustrator', ['ai']],
  ['adobe-photoshop', ['psd']],
  ['svg', ['svg']],
  ['pdf', ['pdf']],
  ['word', ['doc', 'docx', 'rtf']],
  ['powerpoint', ['ppt', 'pptx']],
  ['table', ['csv', 'ods', 'tsv', 'xls', 'xlsx']],
  ['asciidoc', ['adoc']],
  ['markdown', ['md', 'markdown']],
  ['mdx', ['mdx']],
  ['document', ['txt']],
  ['rust', ['rs']],
  ['go', ['go']],
  ['python', ['py', 'pyi', 'pyw']],
  ['java', ['java']],
  ['kotlin', ['kt', 'kts']],
  ['c', ['c']],
  ['h', ['h']],
  ['cpp', ['cc', 'cpp', 'cxx', 'hh', 'hpp', 'hxx']],
  ['csharp', ['cs']],
  ['javascript', ['cjs', 'js', 'mjs']],
  ['react', ['jsx']],
  ['typescript', ['cts', 'mts', 'ts']],
  ['react_ts', ['tsx']],
  ['vue', ['vue']],
  ['svelte', ['svelte']],
  ['astro', ['astro']],
  ['html', ['htm', 'html', 'xhtml']],
  ['css', ['css']],
  ['sass', ['sass', 'scss']],
  ['less', ['less']],
  ['stylus', ['styl']],
  ['json', ['json', 'json5', 'jsonc']],
  ['yaml', ['yaml', 'yml']],
  ['toml', ['toml']],
  ['xml', ['xml']],
  ['console', ['bash', 'fish', 'ksh', 'nu', 'sh', 'zsh']],
  ['powershell', ['ps1', 'psm1']],
  ['command', ['bat', 'cmd']],
  ['lua', ['lua']],
  ['php', ['php']],
  ['swift', ['swift']],
  ['dart', ['dart']],
  ['scala', ['sc', 'scala']],
  ['groovy', ['groovy']],
  ['haskell', ['hs', 'lhs']],
  ['elixir', ['ex', 'exs']],
  ['erlang', ['erl', 'hrl']],
  ['clojure', ['clj', 'cljc', 'cljs', 'edn']],
  ['nim', ['nim']],
  ['zig', ['zig']],
  ['nix', ['nix']],
  ['prisma', ['prisma']],
  ['graphql', ['gql', 'graphql']],
  ['database', ['db', 'duckdb', 'sql', 'sqlite', 'sqlite3']],
  ['proto', ['proto']],
  ['terraform', ['tf', 'tfvars']],
  ['hcl', ['hcl']],
  ['cmake', ['cmake']],
  ['makefile', ['mk']],
  ['gradle', ['gradle']],
  ['solidity', ['sol']],
  ['r', ['r', 'rmd']],
  ['julia', ['jl']],
  ['ocaml', ['ml', 'mli']],
  ['fsharp', ['fs', 'fsi', 'fsx']],
  ['elm', ['elm']],
  ['crystal', ['cr']],
  ['webassembly', ['wasm', 'wat']],
  ['assembly', ['asm', 's']],
  ['vim', ['vim']],
  ['lisp', ['cl', 'el', 'lisp', 'lsp']],
  ['fortran', ['f', 'f90', 'f95', 'for']],
  ['ada', ['ada', 'adb', 'ads']],
  ['pascal', ['pas', 'pp']],
  ['coffee', ['coffee']],
  ['pug', ['jade', 'pug']],
  ['handlebars', ['handlebars', 'hbs']],
  ['twig', ['twig']],
  ['liquid', ['liquid']],
  ['jinja', ['j2', 'jinja']],
  ['nunjucks', ['njk']],
  ['mermaid', ['mmd']],
  ['typst', ['typ']],
  ['jupyter', ['ipynb']],
  ['tex', ['tex']],
  ['bibliography', ['bib']],
  ['lock', ['lock']],
  ['key', ['asc', 'cer', 'crt', 'gpg', 'key', 'p12', 'pem', 'pfx', 'pub']],
  ['font', ['eot', 'otf', 'ttf', 'woff', 'woff2']],
  ['diff', ['diff', 'patch']],
  ['exe', ['exe']],
  ['dll', ['dll', 'dylib', 'so']],
  ['3d', ['blend', 'fbx', 'glb', 'gltf', 'obj', 'stl']],
  ['log', ['log']],
];

/** Lucide fallback by lowercased file name (`file_tables.rs` `NAME_ICONS`). */
const LUCIDE_NAMES: Table<LucideName> = [
  ['FileSliders', ['components.json']],
  ['FileCog', ['meson.build']],
];

/** Lucide fallback by lowercased extension (`file_tables.rs` `EXTENSION_ICONS`). */
const LUCIDE_EXTENSIONS: Table<LucideName> = [
  ['FileText', ['rst']],
  ['FileImage', ['eps']],
  ['FileCode', ['pl', 'pm', 'rb', 'vb']],
  ['FileSliders', ['cfg', 'conf', 'ini', 'properties']],
];

const LANG_BY_NAME = index(LANG_NAMES);
const LANG_BY_EXTENSION = index(LANG_EXTENSIONS);
const LUCIDE_BY_NAME = index(LUCIDE_NAMES);
const LUCIDE_BY_EXTENSION = index(LUCIDE_EXTENSIONS);

/** Every Material icon the tables name: the SVGs bundled in `./langs`. */
export const LANG_ICONS: ReadonlySet<string> = new Set([
  'key',
  ...LANG_BY_NAME.values(),
  ...LANG_BY_EXTENSION.values(),
]);

/** Lowercased extension, preferring the multi-part tarball ones; `''` for none or a dotfile. */
export function extension(name: string): string {
  const tarball = ['tar.bz2', 'tar.gz', 'tar.xz'].find(
    (ext) => name.endsWith(`.${ext}`) && name.length > ext.length + 1,
  );
  if (tarball) return tarball;
  const dot = name.lastIndexOf('.');
  return dot > 0 ? name.slice(dot + 1) : '';
}

/** Material icon by name, including the `.env*`, `dockerfile.*` and `makefile.*` patterns. */
function langByName(name: string): string | undefined {
  if (name === '.env' || name.startsWith('.env.')) return 'key';
  if (name.startsWith('dockerfile.')) return 'docker';
  if (name.startsWith('makefile.')) return 'makefile';
  return LANG_BY_NAME.get(name);
}

/** The icon of a file: Material by name, Lucide by name, Material by extension, Lucide by extension. */
export function fileIcon(fileName: string): FileIcon {
  const name = fileName.toLowerCase();
  const ext = extension(name);
  const lang = langByName(name);
  if (lang) return { kind: 'lang', name: lang };
  const lucide = LUCIDE_BY_NAME.get(name);
  if (lucide) return { kind: 'lucide', name: lucide };
  const langExt = LANG_BY_EXTENSION.get(ext);
  if (langExt) return { kind: 'lang', name: langExt };
  return { kind: 'lucide', name: LUCIDE_BY_EXTENSION.get(ext) ?? 'File' };
}

const EXCLUDED = new Set(['target', 'node_modules', 'dist', 'build', 'out', '.venv', '__pycache__']);
const SOURCE = new Set(['src', 'lib', 'source']);
const TEST = new Set(['test', 'tests', 'spec', '__tests__', 'e2e']);
const GIT = new Set(['.git', '.github', '.gitlab']);

/** The folder's role: ignored (by git or a build-output name), source, test or plain. */
export function folderRole(folderName: string, ignored: boolean): FolderRole {
  const name = folderName.toLowerCase();
  if (ignored || EXCLUDED.has(name)) return 'excluded';
  if (SOURCE.has(name)) return 'source';
  if (TEST.has(name)) return 'test';
  return 'plain';
}

/** The folder's Lucide icon by role, then `.git`/`.github`, then open or closed. */
export function folderIcon(folderName: string, open: boolean, ignored: boolean): LucideName {
  const role = folderRole(folderName, ignored);
  if (role === 'excluded') return 'FolderX';
  if (role === 'source') return 'FolderCode';
  if (role === 'test') return 'FolderCheck';
  const name = folderName.toLowerCase();
  if (GIT.has(name)) return 'FolderGit';
  if (name === 'crates' || name === 'packages') return 'FolderCode';
  return open ? 'FolderOpen' : 'Folder';
}
