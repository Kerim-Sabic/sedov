import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { defineConfig, type Plugin } from 'vite';

/** Writes the service worker with a list of everything the app consists of. */
function offline(): Plugin {
  let out = 'dist';
  return {
    name: 'offline',
    apply: 'build',
    configResolved: (config) => void (out = config.build.outDir),
    closeBundle() {
      const used = ['uqr', '@fontsource-variable/mona-sans', '@fontsource-variable/martian-mono'];
      const licences = used.map((name) => `${name}\n\n${readFileSync(`node_modules/${name}/LICENSE`, 'utf8').trim()}\n`);
      writeFileSync(join(out, 'licenses.txt'), `Sedov contains work by others:\n\n\n${licences.join('\n\n')}`);
      const files = readdirSync(out, { recursive: true, withFileTypes: true })
        .filter((f) => f.isFile())
        .map((f) => relative(out, join(f.parentPath, f.name)).split(sep).join('/'))
        .filter((f) => f !== 'sw.js' && !f.endsWith('.map'))
        .sort();
      const hash = createHash('sha256');
      for (const f of files) hash.update(f).update(readFileSync(join(out, f)));
      const template = readFileSync(new URL('./src/sw.js', import.meta.url), 'utf8');
      const list = files.map((f) => (f === 'index.html' ? './' : f));
      hash.update(template);
      writeFileSync(
        join(out, 'sw.js'),
        template
          .replace("'__VERSION__'", JSON.stringify(hash.digest('hex').slice(0, 12)))
          .replace("['__FILES__']", JSON.stringify(list)),
      );
    },
  };
}

export default defineConfig({
  // Relative, so that it works in any folder of any server.
  base: './',
  build: {
    target: ['es2022', 'safari16', 'chrome100', 'firefox115'],
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    rollupOptions: { input: { app: 'index.html', demo: 'demo.html' } },
  },
  worker: { format: 'es' },
  server: { fs: { allow: ['..'] } },
  plugins: [offline()],
});
