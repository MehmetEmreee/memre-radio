import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig, type Plugin } from 'vite';

/**
 * Üçüncü taraf paketlerin hata iletisi / lisans yorumlarındaki web adreslerini
 * şemasız bırakır; dist/ içinde dış adres görünmez. (W3C XML ad alanları ağ
 * isteği değildir ve DOM için zorunlu olduğundan dokunulmaz.)
 */
function stripDocUrls(): Plugin {
  const pattern = /https?:\/\/(?!www\.w3\.org\/)/g;
  return {
    name: 'memre-strip-doc-urls',
    apply: 'build',
    enforce: 'post',
    generateBundle(_options, bundle) {
      for (const file of Object.values(bundle)) {
        if (file.type === 'chunk') file.code = file.code.replace(pattern, '');
        else if (file.fileName.endsWith('.css')) file.source = String(file.source).replace(pattern, '');
      }
    },
  };
}

export default defineConfig({
  plugins: [react(), tailwindcss(), stripDocUrls()],
  server: {
    host: true,
    proxy: {
      '/api': { target: 'http://127.0.0.1:8765', changeOrigin: false },
      '/ws': { target: 'ws://127.0.0.1:8765', ws: true, changeOrigin: false },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: ['es2022', 'safari16'],
    // CSP: font ve görseller ayrı dosya olarak kalsın.
    assetsInlineLimit: 0,
  },
});
