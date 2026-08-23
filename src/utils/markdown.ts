import DOMPurify from "dompurify";
import { marked } from "marked";

// SEC-4：SKILL.md 属于第三方内容（git/marketplace 安装），marked 默认原样输出
// 内嵌 HTML，经 v-html 注入 webview DOM 即构成 XSS。统一走此入口：
// 1) async:false 锁定同步返回（新版 marked 可能返回 Promise，强转会掩盖分叉）
// 2) DOMPurify 消毒后再交给 v-html
export function renderMarkdown(md: string): string {
  const html = marked.parse(md, { async: false });
  return DOMPurify.sanitize(html);
}
