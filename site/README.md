# Site web de DockCraft / DockCraft website

**FR** — Page statique : `index.html` + `assets/` (CSS compilé, polices, icône). Elle ne charge **aucune ressource tierce** (ni Google Fonts, ni CDN) :
une politique de sécurité de contenu (`<meta http-equiv="Content-Security-Policy">`) le garantit, et bloquerait toute régression.

- **Publier** : copiez le dossier `site/` tel quel (hors `node_modules/`), par exemple vers GitHub Pages.
- **Reconstruire le CSS** après avoir modifié les classes Tailwind de `index.html` : `npm ci && npm run build` (Node.js 18 ou plus récent).
  Le résultat, `assets/site.css`, est versionné : un simple `git clone` suffit pour publier.
- **Polices** (`assets/fonts/`) : Manrope et JetBrains Mono, sous licence SIL OFL 1.1 (textes joints), sous-ensemble latin.

**EN** — Static page: `index.html` + `assets/` (compiled CSS, fonts, icon). It loads **no third-party resource** (no Google Fonts, no CDN); a Content
Security Policy enforces this and would block any regression.

- **Publish**: copy the `site/` folder as is (without `node_modules/`), e.g. to GitHub Pages.
- **Rebuild the CSS** after changing Tailwind classes in `index.html`: `npm ci && npm run build` (Node.js 18 or newer). The output, `assets/site.css`, is committed.
- **Fonts** (`assets/fonts/`): Manrope and JetBrains Mono, SIL OFL 1.1 (license texts included), latin subset.
