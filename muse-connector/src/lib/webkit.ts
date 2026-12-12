// Loaded before React and Radix, including the lazy log and chart views.
import "core-js/es/object/from-entries";
import "core-js/es/promise/all-settled";
import "core-js/es/promise/finally";
import "core-js/es/array/flat-map";
import "core-js/es/array/flat";
import "core-js/es/array/at";
import "core-js/es/string/replace-all";
import "core-js/web/queue-microtask";
import ResizeObserverFallback from "resize-observer-polyfill";

if (!window.ResizeObserver) window.ResizeObserver = ResizeObserverFallback;
if (!window.globalThis) Object.defineProperty(window, "globalThis", { value: window });
