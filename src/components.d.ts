// 全局组件类型声明，使 vue-tsc 识别 main.ts 注册的 lucide 图标组件。
import type {
  List,
  FolderOpen,
  Folder,
  FolderTree,
  Trash2,
  Link2,
  Unlink,
  Link2Off,
  Package,
  CircleDashed,
  CircleAlert,
  TriangleAlert,
  Plus,
  Minus,
  RefreshCw,
  CloudDownload,
  Eye,
  Copy,
  CopyPlus,
  Check,
  CheckCircle,
  X,
  XCircle,
  CircleSlash,
  ChevronRight,
  Search,
  SearchX,
  ChevronDown,
  FileBox,
  Box,
  Share2,
} from "@lucide/vue";

declare module "vue" {
  export interface GlobalComponents {
    List: typeof List;
    FolderOpen: typeof FolderOpen;
    Folder: typeof Folder;
    FolderTree: typeof FolderTree;
    Trash2: typeof Trash2;
    Link2: typeof Link2;
    Unlink: typeof Unlink;
    Link2Off: typeof Link2Off;
    Package: typeof Package;
    CircleDashed: typeof CircleDashed;
    CircleAlert: typeof CircleAlert;
    TriangleAlert: typeof TriangleAlert;
    Plus: typeof Plus;
    Minus: typeof Minus;
    RefreshCw: typeof RefreshCw;
    CloudDownload: typeof CloudDownload;
    Eye: typeof Eye;
    Copy: typeof Copy;
    CopyPlus: typeof CopyPlus;
    Check: typeof Check;
    CheckCircle: typeof CheckCircle;
    X: typeof X;
    XCircle: typeof XCircle;
    CircleSlash: typeof CircleSlash;
    ChevronRight: typeof ChevronRight;
    Search: typeof Search;
    SearchX: typeof SearchX;
    ChevronDown: typeof ChevronDown;
    FileBox: typeof FileBox;
    Box: typeof Box;
    Share2: typeof Share2;
  }
}
