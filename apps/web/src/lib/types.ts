export type NodeKind = 'notebook' | 'section' | 'page';

export type ShareAccess = 'read' | 'write';

export interface ShareEntry {
  username: string;
  access: ShareAccess;
}

export type UserRole = 'admin' | 'user';

export interface UserPublic {
  id: string;
  username: string;
  display_name: string;
  role: UserRole;
  has_password?: boolean;
  created_at: string;
}

export interface LoginResponse {
  token: string;
  user: UserPublic;
}

export interface CreatedUser {
  user: UserPublic;
  token: string;
}

export interface MeInfo {
  username: string;
  display_name: string;
  role: UserRole;
  multi_user: boolean;
}

export type SettingsTab = 'colors' | 'local' | 'server' | 'admin';

export type BlockBarPosition = 'top' | 'bottom' | 'off';

export interface VaultInfo {
  vault_path: string;
  vault_id: string;
}

export interface TreeNode {
  id: string;
  rel_path: string;
  name: string;
  title: string;
  kind: NodeKind;
  order?: number | null;
  icon?: string | null;
  color?: string | null;
  tags: string[];
  sync?: boolean | null;
  effective_sync: boolean;
  owner?: string | null;
  shared_with?: ShareEntry[];
  access?: ShareAccess | null;
  children: TreeNode[];
}

export interface NodeMeta {
  id: string;
  title?: string | null;
  order?: number | null;
  icon?: string | null;
  color?: string | null;
  tags: string[];
  sync?: boolean | null;
  owner?: string | null;
  shared_with?: ShareEntry[];
  created_at?: string | null;
  updated_at?: string | null;
}

export interface Viewport {
  x: number;
  y: number;
  zoom: number;
}

export interface TextBlockData {
  type: 'text';
  bg?: string | null;
}

export interface ImageBlockData {
  type: 'image';
  asset: string;
  alt?: string | null;
  caption?: string | null;
}

export interface BookmarkBlockData {
  type: 'bookmark';
  url: string;
  title?: string | null;
  description?: string | null;
  site_name?: string | null;
  favicon?: string | null;
  thumbnail?: string | null;
  fetched_at?: string | null;
}

export interface VideoBlockData {
  type: 'video';
  source: 'local' | 'remote';
  provider?: string | null;
  video_id?: string | null;
  url?: string | null;
  embed_url?: string | null;
  title?: string | null;
  thumbnail?: string | null;
  asset?: string | null;
}

export interface PdfBlockData {
  type: 'pdf';
  asset: string;
  title?: string | null;
  thumbnail?: string | null;
  page_count?: number | null;
}

export type BlockKind =
  | TextBlockData
  | ImageBlockData
  | BookmarkBlockData
  | VideoBlockData
  | PdfBlockData;

export type CanvasBlock = {
  x: number;
  y: number;
  w: number;
  h?: number | null;
  z: number;
} & BlockKind;

export type EdgeStyle = 'solid' | 'dashed';

export interface CanvasEdge {
  id: string;
  from: string;
  to: string;
  label?: string | null;
  color?: string | null;
  style?: EdgeStyle;
}

export interface CanvasDoc {
  schema_version: number;
  viewport: Viewport;
  blocks: Record<string, CanvasBlock>;
  edges?: CanvasEdge[];
}

export interface PageDoc {
  meta?: NodeMeta | null;
  title?: string | null;
  canvas: CanvasDoc;
  markdown_blocks: Record<string, string>;
}

export interface CreatedPage {
  rel_path: string;
  doc: PageDoc;
}

export interface SearchHit {
  rel_path: string;
  node_id: string;
  title: string;
  snippet: string;
  rank: number;
}

export interface SyncReport {
  uploaded: number;
  downloaded: number;
  deleted_local?: number;
  deleted_remote?: number;
  in_sync: number;
}

export interface ExportReport {
  nodes_exported: number;
  files_exported: number;
  total_bytes: number;
  destination?: string | null;
}

export interface ImportReport {
  notebooks_imported: number;
  files_imported: number;
  total_bytes: number;
  imported_paths: string[];
}
