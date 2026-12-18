// 全局声明：CSS 副作用导入的类型补齐（avoid 逐文件 .css.d.ts），并声明 Tauri 注入的宿主对象。
declare module '*.css' {
  const content: string
  export default content
}

declare module '*.svg' {
  const content: string
  export default content
}

// 图片资源：Vite 会把它们处理成 URL 字符串
declare module '*.png' {
  const src: string
  export default src
}
declare module '*.jpg' {
  const src: string
  export default src
}
declare module '*.webp' {
  const src: string
  export default src
}
