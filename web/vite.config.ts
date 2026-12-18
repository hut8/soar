import tailwindcss from '@tailwindcss/vite';
import devtoolsJson from 'vite-plugin-devtools-json';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';
import { viteStaticCopy } from 'vite-plugin-static-copy';
import externalGlobals from 'rollup-plugin-external-globals';
import { sentryVitePlugin } from '@sentry/vite-plugin';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

// @sentry/sveltekit defaults to browser tracing built on `$app/stores`, which SvelteKit 3 removed:
// it throws as soon as Sentry starts. Its own sentrySvelteKit() plugin swaps in the `$app/state`
// variant, but we use the generic Sentry plugin, so make the same swap here.
const sentryBrowserTracing = join(
	dirname(fileURLToPath(import.meta.resolve('@sentry/sveltekit'))),
	'client/svelte5BrowserTracing.js'
);
if (!existsSync(sentryBrowserTracing)) {
	throw new Error(
		`Sentry's SvelteKit 3 browser tracing moved; update vite.config.ts (${sentryBrowserTracing})`
	);
}

export default defineConfig({
	resolve: {
		alias: [
			{ find: /^@sentry\/sveltekit\/browser-tracing-variant$/, replacement: sentryBrowserTracing }
		]
	},
	plugins: [
		tailwindcss(),
		sveltekit({
			preprocess: vitePreprocess(),
			adapter: adapter({
				fallback: 'index.html'
			}),
			alias: { $lib: 'src/lib' },
			version: { pollInterval: 0 },
			serviceWorker: {
				register: false // We'll handle registration manually
			}
		}),
		devtoolsJson(),
		viteStaticCopy({
			targets: [
				{
					src: [
						'node_modules/cesium/Build/Cesium/{Workers,Assets,Widgets,ThirdParty}/**/*',
						'node_modules/cesium/Build/Cesium/Cesium.js'
					],
					dest: 'cesium',
					rename: { stripBase: 4 } // Strip node_modules/cesium/Build/Cesium
				}
			]
		}),
		// Upload source maps to Sentry (only when SENTRY_AUTH_TOKEN is set)
		// Source maps are also served publicly for browser DevTools debugging
		sentryVitePlugin({
			org: process.env.SENTRY_ORG,
			project: process.env.SENTRY_PROJECT,
			authToken: process.env.SENTRY_AUTH_TOKEN,
			// Don't delete source maps after upload - we want them publicly accessible
			sourcemaps: {
				filesToDeleteAfterUpload: []
			},
			// Only upload if auth token is available (typically in CI)
			disable: !process.env.SENTRY_AUTH_TOKEN
		})
	],
	// Define CESIUM_BASE_URL for the application
	define: {
		CESIUM_BASE_URL: JSON.stringify('/cesium/')
	},
	// Configure build to externalize cesium and use the global Cesium object
	build: {
		// Enable source maps for staging/production debugging
		sourcemap: true,
		rollupOptions: {
			external: ['cesium'],
			plugins: [
				externalGlobals({
					cesium: 'Cesium'
				})
			]
		}
	},
	// Proxy /data/* requests to the Rust backend for local development
	server: {
		proxy: {
			'/data': {
				target: 'http://localhost:61225',
				changeOrigin: true
			}
		}
	},
	// Also proxy for preview mode (bun run preview) so E2E tests work
	preview: {
		proxy: {
			'/data': {
				target: 'http://localhost:61225',
				changeOrigin: true
			}
		}
	}
});
