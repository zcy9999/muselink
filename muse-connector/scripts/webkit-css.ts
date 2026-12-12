import postcss from "postcss";
import type { Plugin } from "vite";

// Lightning CSS lowers nesting, range queries, logical properties and colors,
// but pre-15.4 WebKit discards entire @layer blocks (including the reset).
export function webkitCss(): Plugin {
  return {
    name: "webkit-css",
    apply: "build",
    enforce: "post",
    generateBundle(_, bundle) {
      for (const asset of Object.values(bundle)) {
        if (asset.type !== "asset" || !asset.fileName.endsWith(".css")) continue;
        const source = Buffer.from(asset.source).toString();
        const css = postcss.parse(source);
        css.walkDecls(decl => {
          if (decl.value.includes("dvh")) decl.cloneBefore({ value: decl.value.replaceAll("dvh", "vh") });
          if (decl.prop === "translate") {
            const fallback = postcss.atRule({ name: "supports", params: "not (translate: 1px)" });
            fallback.append(postcss.rule({ selector: (decl.parent as postcss.Rule).selector })
              .append({ prop: "transform", value: "translate(var(--tw-translate-x,0),var(--tw-translate-y,0))" }));
            decl.parent!.after(fallback);
          }
        });
        const legacy = postcss.atRule({ name: "supports", params: "not (color: oklch(0% 0 0))" });
        css.walkAtRules("layer", layer => {
          for (const node of layer.nodes ?? []) legacy.append(node.clone());
        });
        legacy.walkRules(rule => {
          rule.selector = rule.selector.replace(/,\s*:host\b/g, "").replaceAll(":focus-visible", ":focus");
        });
        css.prepend(legacy);
        asset.source = css.toString();
      }
    },
  };
}
