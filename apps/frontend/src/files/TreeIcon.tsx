import {
  Database,
  File,
  FileArchive,
  FileAxis3d,
  FileBox,
  FileBraces,
  FileChartColumn,
  FileCode,
  FileCog,
  FileDiff,
  FileImage,
  FileKey,
  FileLock,
  FileMusic,
  FileSliders,
  FileSpreadsheet,
  FileTerminal,
  FileText,
  FileType,
  FileVideoCamera,
  Folder,
  FolderCheck,
  FolderCode,
  FolderGit,
  FolderOpen,
  FolderX,
  type LucideIcon,
} from 'lucide-react';
import type { FileIcon, LucideName } from './fileIcons.js';

const LUCIDE: Record<LucideName, LucideIcon> = {
  Database,
  File,
  FileArchive,
  FileAxis3d,
  FileBox,
  FileBraces,
  FileChartColumn,
  FileCode,
  FileCog,
  FileDiff,
  FileImage,
  FileKey,
  FileLock,
  FileMusic,
  FileSliders,
  FileSpreadsheet,
  FileTerminal,
  FileText,
  FileType,
  FileVideoCamera,
  Folder,
  FolderCheck,
  FolderCode,
  FolderGit,
  FolderOpen,
  FolderX,
};

/** URLs of the Material SVGs, emitted as separate files: the browser loads only the ones a row shows. */
const LANG_URLS: Record<string, string> = Object.fromEntries(
  Object.entries(
    import.meta.glob<string>('./langs/*.svg', { eager: true, query: '?no-inline', import: 'default' }),
  ).map(([path, url]) => [path.slice('./langs/'.length, -'.svg'.length), url]),
);

/** A file-tree icon: a coloured Material SVG, or a Lucide icon in `color` (default: currentColor). */
export function TreeIcon({ icon, size = 16, color }: { icon: FileIcon; size?: number; color?: string }) {
  const url = icon.kind === 'lang' ? LANG_URLS[icon.name] : undefined;
  if (url) return <img className="tree-icon" src={url} width={size} height={size} alt="" draggable={false} />;
  const Glyph = LUCIDE[icon.kind === 'lucide' ? icon.name : 'File'];
  return <Glyph className="tree-icon" size={size} strokeWidth={1.75} color={color} aria-hidden="true" />;
}
