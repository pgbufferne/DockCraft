# Guide d'utilisation de DockCraft (User Guide)

*English version follows below.*

---

## 1. Comprendre les 3 zones du Dock

Le dock est divisé par des séparateurs verticaux (ou horizontaux) en trois zones :

1. **Zone 1 (Gauche / Haut) — Lanceur et applications épinglées**
   - **Bouton Applications** : Ouvre le lanceur intégré plein écran avec recherche instantanée au clavier (`Échap` ou clic extérieur pour fermer, flèches + `Entrée` pour lancer).
   - **Applications épinglées** : Réorganisez-les librement par **glisser-déposer**. Déposez un fichier sur une icône d'application pour l'ouvrir directement avec celle-ci.
2. **Zone 2 (Centre) — Applications actives et arrière-plan**
   - Affiche les applications ouvertes qui ne sont pas épinglées, les applications récemment fermées, ainsi que les applications réduites dans la zone de notification (systray).
   - Un **point lumineux** sous l'icône indique que l'application est en cours d'exécution (plus marqué pour l'application au premier plan).
3. **Zone 3 (Droite / Bas) — Fenêtres réduites, Piles de dossiers et Corbeille**
   - **Fenêtres réduites** : Affiche les fenêtres minimisées (sauf si l'option *« Réduire les fenêtres dans l'icône de l'application »* est activée).
   - **Piles de dossiers (Stacks)** : Accès rapide à vos dossiers favoris (`Téléchargements` par défaut).
   - **Corbeille** : Indique si la corbeille est vide ou pleine, et permet de l'ouvrir ou de la vider via un clic droit.

---

## 2. Gestes, clics et raccourcis

- **Clic gauche sur une icône** :
  - Lance l'application si elle est fermée, ou restaure/active sa fenêtre.
  - Si plusieurs fenêtres sont ouvertes, alterne entre elles.
  - Si l'application est déjà active au premier plan, le comportement est configurable (*Ne rien faire*, *Réduire la fenêtre active*, ou *Réduire toutes les fenêtres*).
- **Clic droit sur une icône** : Affiche les fenêtres ouvertes de l'application, ses actions rapides (ex. *Nouvelle fenêtre privée*), et permet de l'épingler/désépingler ou de la fermer.
- **Clic droit sur un séparateur ou le fond du dock** : Ouvre le menu global (Position, Masquage, Magnification, Réglages, Quitter).
- **Glisser-déposer d'un dossier sur le dock** : Crée automatiquement une nouvelle Pile de dossiers en Zone 3.
- **Molette de la souris** : Fait défiler le dock si le nombre d'icônes dépasse la largeur de l'écran.

---

## 3. Piles de dossiers (Stacks)

Faites un clic droit sur une pile dans le dock pour changer son mode d'affichage :
- **Éventail (`fan`)** : Liste compacte des 8 éléments les plus récents.
- **Grille (`grid`)** : Affichage en icônes sur 4 colonnes.
- **Liste (`list`)** : Liste défilante complète du contenu du dossier.

---

## 4. Configuration (`config.toml`)

DockCraft crée automatiquement son fichier de configuration au premier démarrage et le **recharge à chaud** dès que vous le modifiez :
- **Linux** : `~/.config/dockcraft/config.toml`
- **Windows** : `%APPDATA%\dockcraft\config.toml`

### Premier démarrage
Sans configuration existante, DockCraft épingle les applications que votre système désigne par défaut (gestionnaire de fichiers, navigateur, messagerie s'il y en a une, terminal) et crée une pile vers votre dossier de téléchargements (`path = "$DOWNLOADS"`, qui désigne le vrai dossier de la machine quelle que soit la langue du système). Il écrit alors `config.toml`. Pour rejouer cette détection, renommez ou supprimez le fichier.

### Chemins portables pour les Piles
Vous pouvez utiliser des variables portables dans `[[stacks]]` afin de partager votre configuration entre Linux et Windows :
- `$DOWNLOADS` (dossier Téléchargements / Downloads)
- `$DOCUMENTS` (dossier Documents)
- `$DESKTOP` (dossier Bureau / Desktop)
- `~/mon_dossier` ou `~\mon_dossier` (relatif à votre dossier personnel)

Un dossier connu qui n'existe pas sur la machine est remplacé par votre dossier personnel.

```toml
[[stacks]]
path = "$DOWNLOADS"
display = "fan"
```

---

## 5. Ligne de commande (CLI) & Automatisation

DockCraft embarque un serveur IPC local permettant de piloter le dock depuis un terminal ou un script :

| Commande | Description |
| :--- | :--- |
| `dockcraft --prefs [onglet]` | Ouvre la fenêtre des préférences (`appearance`, `position`, `windows`, `advanced`). |
| `dockcraft --state` | Affiche l'état complet du dock et des fenêtres au format JSON. |
| `dockcraft --pin <app_id>` | Épingle une application, avec l'identifiant exact que le dock lui donne (ex. `firefox-esr.desktop` sous Linux, `Firefox.lnk` sous Windows). Le plus simple : clic droit sur l'icône → *Garder dans le Dock*. |
| `dockcraft --unpin <app_id>` | Retire une application des favoris épinglés. |
| `dockcraft --badge <app_id> <n>` | Affiche un badge numérique sur une icône (`0` pour le retirer). |
| `dockcraft --bounce <app_id>` | Déclenche une animation de rebond sur une icône. |
| `dockcraft --reload` | Force le rechargement immédiat de `config.toml`. |
| `dockcraft --quit` | Ferme proprement DockCraft. |
| `dockcraft --renderer glow\|wgpu` | Impose le moteur de rendu pour cette exécution (voir la section 6). |
| `dockcraft --config <fichier>` | Utilise un autre fichier de configuration. |

---

## 6. Moteur de rendu et mémoire

Par défaut, DockCraft dessine son interface avec **glow** (OpenGL), nettement plus léger en mémoire que **wgpu**.

- **Repli automatique** : si glow ne démarre pas sur votre machine (machine virtuelle, bureau à distance, pilote graphique ancien) ou fait planter le démarrage, DockCraft choisit **wgpu**, l'enregistre dans `config.toml` (`[render]` → `backend = "wgpu"`) et se relance. Pendant les premières secondes, un petit fichier `startup.lock` apparaît à côté de `config.toml` : c'est normal.
- **Choix manuel** : *Réglages → Avancé & CLI → Moteur de rendu*. Le changement est pris en compte au prochain démarrage du Dock.
- **Dépannage** : si l'affichage est noir ou absent sans que DockCraft plante, lancez `dockcraft --renderer wgpu` (valable pour une seule exécution), puis choisissez wgpu dans les réglages.

---

# DockCraft User Guide (English)

## 1. The 3-Zone Layout

The dock is divided by separators into three distinct zones:
1. **Zone 1 (Left / Top) — App Launcher & Pinned Apps**:
   - **Applications button**: Opens the built-in searchable app launcher (`Esc` or outside click to close, arrow keys + `Enter` to launch).
   - **Pinned apps**: Drag and drop icons to reorder them, or drop files onto an app icon to open them with that application.
2. **Zone 2 (Center) — Running & Background Apps**:
   - Shows open unpinned apps, recently closed apps, and apps minimized to the notification area (systray).
   - An indicator dot shows running applications (highlighted for the focused app).
3. **Zone 3 (Right / Bottom) — Minimized Windows, Folder Stacks & Trash**:
   - **Minimized windows**: Displays minimized windows (unless *"Minimize windows into application icon"* is enabled).
   - **Folder stacks**: Quick access to folders (`$DOWNLOADS` by default).
   - **Trash**: Reflects empty/full state with right-click open and empty actions.

## 2. Configuration (`config.toml`)

DockCraft generates a default configuration on first run (detecting your default browser, file manager, mail client, and terminal, and pointing the Downloads stack at your real Downloads folder) and hot-reloads changes on save. To replay this detection, rename or delete the file:
- **Linux**: `~/.config/dockcraft/config.toml`
- **Windows**: `%APPDATA%\dockcraft\config.toml`

Portable folder tokens supported in `[[stacks]]`: `$DOWNLOADS`, `$DOCUMENTS`, `$DESKTOP`, and `~/...`. A known folder that does not exist on the machine falls back to your home folder.

## 3. CLI Reference

- `dockcraft --prefs [tab]`: Open settings (`appearance`, `position`, `windows`, `advanced`).
- `dockcraft --state`: Output current dock state, windows, and monitor geometry as JSON.
- `dockcraft --pin <app_id>` / `--unpin <app_id>`: Pin or unpin an application, using the exact id the dock gives it (e.g. `firefox-esr.desktop` on Linux, `Firefox.lnk` on Windows). The easiest way: right-click the icon → *Keep in Dock*.
- `dockcraft --badge <app_id> <count>`: Set or clear (`0`) a notification badge.
- `dockcraft --bounce <app_id>`: Trigger an attention bounce animation.
- `dockcraft --reload` / `--quit`: Hot-reload configuration or quit gracefully.
- `dockcraft --renderer glow|wgpu`: Force the graphics engine for one run (see section 4).
- `dockcraft --config <file>`: Use another configuration file.

## 4. Rendering Engine & Memory

By default DockCraft draws its interface with **glow** (OpenGL), which uses far less memory than **wgpu**.

- **Automatic fallback**: if glow cannot start on your machine (virtual machine, remote desktop, old graphics driver) or crashes during startup, DockCraft switches to **wgpu**, saves it in `config.toml` (`[render]` → `backend = "wgpu"`) and restarts. A small `startup.lock` file briefly appears next to `config.toml` during startup: this is normal.
- **Manual choice**: *Settings → Advanced & CLI → Rendering engine*. The change applies the next time the Dock starts.
- **Troubleshooting**: if the display is black or missing without a crash, run `dockcraft --renderer wgpu` (one run only), then choose wgpu in the settings.