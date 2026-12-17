// MapLibre 6 loads its worker from a URL next to its own module, which doesn't exist
// once Vite has bundled it. Bundle the worker and register its URL instead.
// Import MapLibre from here, not from 'maplibre-gl', wherever a map is created.
import { setWorkerUrl } from 'maplibre-gl';
import workerUrl from 'maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url';

setWorkerUrl(workerUrl);

export * from 'maplibre-gl';
