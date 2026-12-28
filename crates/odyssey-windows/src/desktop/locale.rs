//! Translations for static Windows UI labels. Pass paths and user content
//! directly to the renderer. Each optional tab suffix is also accepted on
//! menu labels and kept verbatim without allocating in the drawing path.
macro_rules! labels {
    ($($en:literal $(| $alias:literal)* $(+ $key:literal)? => $de:literal, $fr:literal, $es:literal, $ml:literal;)*) => {
        pub(super) fn translate(language: usize, text: &str) -> &str {
            if !(1..=4).contains(&language) {
                return text;
            }
            let choices = match text {
                $(
                    $en $(| $alias)* => [$de, $fr, $es, $ml],
                    $(concat!($en,$key) => [concat!($de,$key),concat!($fr,$key),concat!($es,$key),concat!($ml,$key)],)?
                )*
                _ => return text,
            };
            choices[language - 1]
        }

        #[test]
        fn every_translation_is_present_and_preserves_key_bindings() {
            for language in 1..=4 {
                $(
                    assert!(!translate(language,$en).is_empty());
                    $(assert_eq!(translate(language,$alias),translate(language,$en));)*
                    $(assert_eq!(translate(language,concat!($en,$key)).strip_suffix($key),Some(translate(language,$en)));)?
                )*
            }
        }
    };
}

labels! {
    "Initial" => "Anfangsbuchstabe", "Initiale", "Inicial", "ആദ്യാക്ഷരം";
    "Cancel queued" => "Wartenden Vorgang abbrechen", "Annuler l’opération en attente", "Cancelar operación en cola", "കാത്തിരിക്കുന്ന പ്രവർത്തനം റദ്ദാക്കുക";
    "Play media" => "Medien abspielen", "Lire le média", "Reproducir archivo multimedia", "മീഡിയ പ്ലേ ചെയ്യുക";
    "Pause" => "Pausieren", "Mettre en pause", "Pausar", "താൽക്കാലികമായി നിർത്തുക";
    "Resume" => "Fortsetzen", "Reprendre", "Reanudar", "തുടരുക";
    "Stop" => "Beenden", "Arrêter", "Detener", "നിർത്തുക";
    "Choose custom app…" => "Eigene App auswählen…", "Choisir une application…", "Elegir aplicación personalizada…", "ആപ്പ് തിരഞ്ഞെടുക്കുക…";
    "Open in custom app…" => "In eigener App öffnen…", "Ouvrir dans l’application choisie…", "Abrir en aplicación personalizada…", "തിരഞ്ഞെടുത്ത ആപ്പിൽ തുറക്കുക…";
    "Manage custom app…" => "Eigene App verwalten…", "Gérer l’application choisie…", "Gestionar aplicación personalizada…", "തിരഞ്ഞെടുത്ത ആപ്പ് നിയന്ത്രിക്കുക…";
    "Rename selected items…" => "Ausgewählte Elemente umbenennen…", "Renommer les éléments sélectionnés…", "Cambiar nombre a los elementos seleccionados…", "തിരഞ്ഞെടുത്ത ഇനങ്ങളുടെ പേര് മാറ്റുക…";
    "Language…" => "Sprache…", "Langue…", "Idioma…", "ഭാഷ…";
    "Restore from Trash…" => "Aus Papierkorb wiederherstellen…", "Restaurer depuis la corbeille…", "Restaurar desde la papelera…", "ചവറ്റുകുട്ടയിൽ നിന്ന് വീണ്ടെടുക്കുക…";
    "Language" => "Sprache", "Langue", "Idioma", "ഭാഷ";
    "Select" => "Auswahl", "Sélection", "Elegir", "തിരഞ്ഞെടുക്കുക";
    "View" => "Ansicht", "Affichage", "Vista", "കാഴ്ച";
    "Network" => "Netzwerk", "Réseau", "Red", "നെറ്റ്‌വർക്ക്";
    "Theme" => "Design", "Thème", "Tema", "തീം";
    "Applications" => "Anwendungen", "Applications", "Aplicaciones", "ആപ്പുകൾ";
    "Connect to server" | "Connect to Server" => "Mit Server verbinden", "Connexion au serveur", "Conectar al servidor", "സെർവറുമായി ബന്ധിപ്പിക്കുക";
    "Drive Storage" => "Laufwerkspeicher", "Stockage du disque", "Espacio en disco", "ഡിസ്ക് സംഭരണം";
    "Empty" => "Leer", "Vide", "Vacío", "ശൂന്യം";
    "Favorites" => "Favoriten", "Favoris", "Favoritos", "പ്രിയപ്പെട്ടവ";
    "File" => "Datei", "Fichier", "Archivo", "ഫയൽ";
    "File System" => "Dateisystem", "Système de fichiers", "Sistema de archivos", "ഫയൽ സിസ്റ്റം";
    "Files" => "Dateien", "Fichiers", "Archivos", "ഫയലുകൾ";
    "Filter" => "Filter", "Filtre", "Filtro", "ഫിൽട്ടർ";
    "Folder" | "folder" => "Ordner", "Dossier", "Carpeta", "ഫോൾഡർ";
    "Folders" => "Ordner", "Dossiers", "Carpetas", "ഫോൾഡറുകൾ";
    "Free" => "Frei", "Libre", "Libre", "ലഭ്യം";
    "Group" => "Gruppieren", "Grouper", "Agrupar", "ഗ്രൂപ്പാക്കുക";
    "Home" => "Persönlicher Ordner", "Accueil", "Inicio", "ഹോം";
    "Kind" | "Type" => "Typ", "Type", "Tipo", "തരം";
    "Loading preview…" => "Vorschau wird geladen…", "Chargement de l’aperçu…", "Cargando vista previa…", "പ്രിവ്യൂ ലോഡ് ചെയ്യുന്നു…";
    "Locations" => "Orte", "Emplacements", "Ubicaciones", "സ്ഥാനങ്ങൾ";
    "Modified" => "Geändert", "Modification", "Modificado", "മാറ്റിയത്";
    "Name" => "Name", "Nom", "Nombre", "പേര്";
    "No matching items" => "Keine Treffer", "Aucun résultat", "Sin resultados", "പൊരുത്തങ്ങളില്ല";
    "Pin folder" | "Pin Folder" => "Ordner anheften", "Épingler le dossier", "Fijar carpeta", "ഫോൾഡർ പിൻ ചെയ്യുക";
    "Preview" + "\tSpace" => "Vorschau", "Aperçu", "Vista previa", "പ്രിവ്യൂ";
    "Recents" => "Zuletzt verwendet", "Récents", "Recientes", "സമീപകാലം";
    "Select a file to preview" => "Datei für die Vorschau auswählen", "Sélectionnez un fichier pour l’aperçu", "Selecciona un archivo para ver la vista previa", "പ്രിവ്യൂവിനായി ഒരു ഫയൽ തിരഞ്ഞെടുക്കുക";
    "Shared" => "Geteilt", "Partagés", "Compartidos", "പങ്കിട്ടവ";
    "Size" => "Größe", "Taille", "Tamaño", "വലുപ്പം";
    "Starred" => "Markiert", "Favoris étoilés", "Destacados", "നക്ഷത്രമിട്ടവ";
    "Tags" => "Schlagwörter", "Étiquettes", "Etiquetas", "ടാഗുകൾ";
    "This folder is empty" => "Dieser Ordner ist leer", "Ce dossier est vide", "Esta carpeta está vacía", "ഈ ഫോൾഡർ ശൂന്യമാണ്";
    "Total" => "Gesamt", "Total", "Total", "ആകെ";
    "Trash" | "Recycle Bin" => "Papierkorb", "Corbeille", "Papelera", "ചവറ്റുകുട്ട";
    "Undo" + "\tCtrl+Z" => "Rückgängig", "Annuler", "Deshacer", "പഴയപടിയാക്കുക";
    "Used" => "Belegt", "Utilisé", "Usado", "ഉപയോഗിച്ചത്";
    "Back" => "Zurück", "Précédent", "Atrás", "പിന്നോട്ട്";
    "Forward" => "Vorwärts", "Suivant", "Adelante", "മുന്നോട്ട്";
    "Parent folder" => "Übergeordneter Ordner", "Dossier parent", "Carpeta superior", "മുകളിലെ ഫോൾഡർ";
    "Refresh" => "Aktualisieren", "Actualiser", "Actualizar", "പുതുക്കുക";
    "Search" => "Suchen", "Rechercher", "Buscar", "തിരയുക";
    "Search index" => "Suchindex", "Index de recherche", "Índice de búsqueda", "തിരയൽ സൂചിക";
    "Share" => "Teilen", "Partager", "Compartir", "പങ്കിടുക";
    "Sort" => "Sortieren", "Trier", "Ordenar", "ക്രമീകരിക്കുക";
    "Selection" => "Auswahl", "Sélection", "Selección", "തിരഞ്ഞെടുപ്പ്";
    "Zoom in" => "Vergrößern", "Agrandir", "Ampliar", "വലുതാക്കുക";
    "Zoom out" => "Verkleinern", "Réduire", "Reducir", "ചെറുതാക്കുക";
    "Reset zoom" => "Zoom zurücksetzen", "Réinitialiser le zoom", "Restablecer zoom", "സൂം പുനഃക്രമീകരിക്കുക";
    "Close tab" => "Tab schließen", "Fermer l’onglet", "Cerrar pestaña", "ടാബ് അടയ്ക്കുക";
    "Close preview" => "Vorschau schließen", "Fermer l’aperçu", "Cerrar vista previa", "പ്രിവ്യൂ അടയ്ക്കുക";
    "Close window" => "Fenster schließen", "Fermer la fenêtre", "Cerrar ventana", "ജാലകം അടയ്ക്കുക";
    "Maximize or restore" => "Maximieren oder wiederherstellen", "Agrandir ou restaurer", "Maximizar o restaurar", "വലുതാക്കുക അല്ലെങ്കിൽ പഴയപടിയാക്കുക";
    "Minimize" => "Minimieren", "Réduire la fenêtre", "Minimizar", "ചുരുക്കുക";
    "More options" => "Weitere Optionen", "Plus d’options", "Más opciones", "കൂടുതൽ ഓപ്ഷനുകൾ";
    "Clear filter" => "Filter entfernen", "Effacer le filtre", "Quitar filtro", "ഫിൽട്ടർ നീക്കുക";
    "Columns view" => "Spaltenansicht", "Vue en colonnes", "Vista en columnas", "നിരകളായി കാണുക";
    "Grid view" => "Rasteransicht", "Vue en grille", "Vista de cuadrícula", "ഗ്രിഡായി കാണുക";
    "Gallery view" => "Galerieansicht", "Vue en galerie", "Vista de galería", "ഗാലറിയായി കാണുക";
    "List view" => "Listenansicht", "Vue en liste", "Vista de lista", "പട്ടികയായി കാണുക";
    "Edit folder path" => "Ordnerpfad bearbeiten", "Modifier le chemin du dossier", "Editar ruta de la carpeta", "ഫോൾഡർ പാത തിരുത്തുക";
    "Toggle sidebar" => "Seitenleiste umschalten", "Afficher ou masquer le volet latéral", "Mostrar u ocultar barra lateral", "സൈഡ്‌ബാർ കാണിക്കുക അല്ലെങ്കിൽ മറയ്ക്കുക";
    "Toggle preview" => "Vorschau umschalten", "Afficher ou masquer l’aperçu", "Mostrar u ocultar vista previa", "പ്രിവ്യൂ കാണിക്കുക അല്ലെങ്കിൽ മറയ്ക്കുക";
    "Toggle split view" => "Geteilte Ansicht umschalten", "Activer ou désactiver la vue scindée", "Alternar vista dividida", "വിഭജിച്ച കാഴ്ച മാറ്റുക";
    "Press" => "Drücken", "Appuyer", "Pulsar", "അമർത്തുക";
    "Red" => "Rot", "Rouge", "Rojo", "ചുവപ്പ്";
    "Orange" => "Orange", "Orange", "Naranja", "ഓറഞ്ച്";
    "Yellow" => "Gelb", "Jaune", "Amarillo", "മഞ്ഞ";
    "Green" => "Grün", "Vert", "Verde", "പച്ച";
    "Blue" => "Blau", "Bleu", "Azul", "നീല";
    "Purple" => "Violett", "Violet", "Morado", "പർപ്പിൾ";
    "Gray" => "Grau", "Gris", "Gris", "ചാരനിറം";
    "item" => "Element", "élément", "elemento", "ഇനം";
    "items" => "Elemente", "éléments", "elementos", "ഇനങ്ങൾ";
    "selected" => "ausgewählt", "sélectionnés", "seleccionados", "തിരഞ്ഞെടുത്തു";
    "of" => "von", "sur", "de", "ൽ";
    "available" => "verfügbar", "disponibles", "disponibles", "ലഭ്യമാണ്";
    "An operation is running" => "Ein Vorgang läuft", "Une opération est en cours", "Hay una operación en curso", "ഒരു പ്രവർത്തനം നടക്കുന്നു";
    "Build or rebuild this folder’s index" => "Ordnerindex erstellen oder erneuern", "Créer ou recréer l’index du dossier", "Crear o reconstruir el índice de la carpeta", "ഈ ഫോൾഡറിന്റെ സൂചിക നിർമ്മിക്കുകയോ പുതുക്കുകയോ ചെയ്യുക";
    "Burgundy" => "Burgunderrot", "Bordeaux", "Burdeos", "ബർഗണ്ടി";
    "Cancel operation" => "Vorgang abbrechen", "Annuler l’opération", "Cancelar operación", "പ്രവർത്തനം റദ്ദാക്കുക";
    "Choose a folder" => "Ordner auswählen", "Choisir un dossier", "Elegir carpeta", "ഒരു ഫോൾഡർ തിരഞ്ഞെടുക്കുക";
    "Choose a tag to browse" => "Schlagwort zum Durchsuchen wählen", "Choisir une étiquette à parcourir", "Elegir una etiqueta para explorar", "കാണാൻ ഒരു ടാഗ് തിരഞ്ഞെടുക്കുക";
    "Clear selection" + "\tEsc" => "Auswahl aufheben", "Désélectionner", "Quitar selección", "തിരഞ്ഞെടുപ്പ് ഒഴിവാക്കുക";
    "Columns" + "\tCtrl+3" => "Spalten", "Colonnes", "Columnas", "നിരകൾ";
    "Compare folders…" => "Ordner vergleichen…", "Comparer les dossiers…", "Comparar carpetas…", "ഫോൾഡറുകൾ താരതമ്യം ചെയ്യുക…";
    "Compress to ZIP" => "Als ZIP komprimieren", "Compresser en ZIP", "Comprimir en ZIP", "ZIP ആക്കി ചുരുക്കുക";
    "Copy" + "\tCtrl+C" => "Kopieren", "Copier", "Copiar", "പകർത്തുക";
    "Copy files" => "Dateien kopieren", "Copier les fichiers", "Copiar archivos", "ഫയലുകൾ പകർത്തുക";
    "Copy folder path" => "Ordnerpfad kopieren", "Copier le chemin du dossier", "Copiar ruta de la carpeta", "ഫോൾഡർ പാത പകർത്തുക";
    "Copy path" => "Pfad kopieren", "Copier le chemin", "Copiar ruta", "പാത പകർത്തുക";
    "Copy paths" => "Pfade kopieren", "Copier les chemins", "Copiar rutas", "പാതകൾ പകർത്തുക";
    "Copy to other pane" => "In anderen Bereich kopieren", "Copier dans l’autre volet", "Copiar al otro panel", "മറ്റേ പാളിയിലേക്ക് പകർത്തുക";
    "Cut" + "\tCtrl+X" => "Ausschneiden", "Couper", "Cortar", "മുറിക്കുക";
    "Dark" => "Dunkel", "Sombre", "Oscuro", "ഇരുണ്ടത്";
    "Date modified" | "Date Modified" => "Änderungsdatum", "Date de modification", "Fecha de modificación", "മാറ്റിയ തീയതി";
    "Duplicate" + "\tCtrl+D" => "Duplizieren", "Dupliquer", "Duplicar", "തനിപ്പകർപ്പുണ്ടാക്കുക";
    "Exclude names (separate with ;)…" => "Namen ausschließen (mit ; trennen)…", "Exclure des noms (séparer par ;)…", "Excluir nombres (separar con ;)…", "പേരുകൾ ഒഴിവാക്കുക (; ഉപയോഗിച്ച് വേർതിരിക്കുക)…";
    "Extract ZIP here" => "ZIP hier entpacken", "Extraire le ZIP ici", "Extraer ZIP aquí", "ZIP ഇവിടെ തുറന്നെടുക്കുക";
    "File Operations" | "File operations" + "\tCtrl+J" => "Dateivorgänge", "Opérations sur les fichiers", "Operaciones de archivos", "ഫയൽ പ്രവർത്തനങ്ങൾ";
    "Find duplicates" => "Duplikate suchen", "Rechercher les doublons", "Buscar duplicados", "തനിപ്പകർപ്പുകൾ കണ്ടെത്തുക";
    "Gallery" + "\tCtrl+4" => "Galerie", "Galerie", "Galería", "ഗാലറി";
    "Ice Blue" => "Eisblau", "Bleu glacier", "Azul hielo", "ഐസ് നീല";
    "Icons" + "\tCtrl+1" => "Symbole", "Icônes", "Iconos", "ഐക്കണുകൾ";
    "Invert selection" => "Auswahl umkehren", "Inverser la sélection", "Invertir selección", "തിരഞ്ഞെടുപ്പ് വിപരീതമാക്കുക";
    "Light" => "Hell", "Clair", "Claro", "ഇളം നിറം";
    "List" + "\tCtrl+2" => "Liste", "Liste", "Lista", "പട്ടിക";
    "Move to Trash" + "\tDelete" => "In den Papierkorb verschieben", "Mettre à la corbeille", "Mover a la papelera", "ചവറ്റുകുട്ടയിലേക്ക് മാറ്റുക";
    "Move to other pane" => "In anderen Bereich verschieben", "Déplacer dans l’autre volet", "Mover al otro panel", "മറ്റേ പാളിയിലേക്ക് മാറ്റുക";
    "New folder" + "\tCtrl+Shift+N" => "Neuer Ordner", "Nouveau dossier", "Nueva carpeta", "പുതിയ ഫോൾഡർ";
    "New tab" + "\tCtrl+T" => "Neuer Tab", "Nouvel onglet", "Nueva pestaña", "പുതിയ ടാബ്";
    "No grouping" => "Keine Gruppierung", "Aucun regroupement", "Sin agrupar", "ഗ്രൂപ്പാക്കേണ്ട";
    "No recent operations" => "Keine letzten Vorgänge", "Aucune opération récente", "Sin operaciones recientes", "സമീപകാല പ്രവർത്തനങ്ങളില്ല";
    "Open folder in new tab" => "Ordner in neuem Tab öffnen", "Ouvrir le dossier dans un nouvel onglet", "Abrir carpeta en nueva pestaña", "പുതിയ ടാബിൽ ഫോൾഡർ തുറക്കുക";
    "Open in Windows Shell" => "In Windows-Shell öffnen", "Ouvrir dans le shell Windows", "Abrir en el shell de Windows", "Windows ഷെല്ലിൽ തുറക്കുക";
    "Open terminal here" + "\tCtrl+Shift+O" => "Terminal hier öffnen", "Ouvrir un terminal ici", "Abrir terminal aquí", "ടെർമിനൽ ഇവിടെ തുറക്കുക";
    "Open with…" => "Öffnen mit…", "Ouvrir avec…", "Abrir con…", "മറ്റൊരു ആപ്പിൽ തുറക്കുക…";
    "Open" + "\tEnter" => "Öffnen", "Ouvrir", "Abrir", "തുറക്കുക";
    "Operation in progress…" => "Vorgang läuft…", "Opération en cours…", "Operación en curso…", "പ്രവർത്തനം നടക്കുന്നു…";
    "Paste" + "\tCtrl+V" => "Einfügen", "Coller", "Pegar", "ഒട്ടിക്കുക";
    "Properties" + "\tAlt+Enter" => "Eigenschaften", "Propriétés", "Propiedades", "ഗുണങ്ങൾ";
    "Rebuild to include new names" => "Für neue Namen Index erneuern", "Recréer l’index pour inclure les nouveaux noms", "Reconstruir para incluir nombres nuevos", "പുതിയ പേരുകൾ ഉൾപ്പെടുത്താൻ സൂചിക പുതുക്കുക";
    "Redo" + "\tCtrl+Y" => "Wiederholen", "Rétablir", "Rehacer", "വീണ്ടും ചെയ്യുക";
    "Remove this folder’s index" => "Ordnerindex entfernen", "Supprimer l’index du dossier", "Eliminar el índice de la carpeta", "ഈ ഫോൾഡറിന്റെ സൂചിക നീക്കുക";
    "Rename" + "\tF2" => "Umbenennen", "Renommer", "Cambiar nombre", "പേര് മാറ്റുക";
    "Reverse order" => "Reihenfolge umkehren", "Inverser l’ordre", "Invertir orden", "ക്രമം വിപരീതമാക്കുക";
    "Review interrupted operations…" => "Unterbrochene Vorgänge prüfen…", "Examiner les opérations interrompues…", "Revisar operaciones interrumpidas…", "തടസ്സപ്പെട്ട പ്രവർത്തനങ്ങൾ പരിശോധിക്കുക…";
    "Search file contents" + "\tCtrl+Shift+Enter" => "Dateiinhalte durchsuchen", "Chercher dans les fichiers", "Buscar en el contenido", "ഫയലുകളുടെ ഉള്ളിൽ തിരയുക";
    "Search indexed names…" => "Indizierte Namen suchen…", "Rechercher les noms indexés…", "Buscar nombres indexados…", "സൂചികയിലെ പേരുകൾ തിരയുക…";
    "Search index…" => "Suchindex…", "Index de recherche…", "Índice de búsqueda…", "തിരയൽ സൂചിക…";
    "Search subfolders" + "\tCtrl+Enter" => "Unterordner durchsuchen", "Rechercher dans les sous-dossiers", "Buscar en subcarpetas", "ഉപഫോൾഡറുകളിൽ തിരയുക";
    "Select all" + "\tCtrl+A" => "Alles auswählen", "Tout sélectionner", "Seleccionar todo", "എല്ലാം തിരഞ്ഞെടുക്കുക";
    "Show archive contents" => "Archivinhalt anzeigen", "Afficher le contenu de l’archive", "Mostrar contenido del archivo comprimido", "ആർക്കൈവിലെ ഉള്ളടക്കം കാണിക്കുക";
    "Show file extensions" => "Dateierweiterungen anzeigen", "Afficher les extensions", "Mostrar extensiones", "ഫയൽ എക്സ്റ്റൻഷനുകൾ കാണിക്കുക";
    "Show hidden files" + "\tCtrl+H" => "Versteckte Dateien anzeigen", "Afficher les fichiers cachés", "Mostrar archivos ocultos", "മറഞ്ഞ ഫയലുകൾ കാണിക്കുക";
    "Show sidebar" => "Seitenleiste anzeigen", "Afficher le volet latéral", "Mostrar barra lateral", "സൈഡ്‌ബാർ കാണിക്കുക";
    "Show status bar" => "Statusleiste anzeigen", "Afficher la barre d’état", "Mostrar barra de estado", "സ്ഥിതിപ്പട്ട കാണിക്കുക";
    "Sort and filter…" => "Sortieren und filtern…", "Trier et filtrer…", "Ordenar y filtrar…", "ക്രമീകരിക്കുകയും ഫിൽട്ടർ ചെയ്യുകയും ചെയ്യുക…";
    "Split view" + "\tF3" => "Geteilte Ansicht", "Vue scindée", "Vista dividida", "വിഭജിച്ച കാഴ്ച";
    "Tags…" => "Schlagwörter…", "Étiquettes…", "Etiquetas…", "ടാഗുകൾ…";
    "Trash animations" => "Papierkorb-Animationen", "Animations de la corbeille", "Animaciones de la papelera", "ചവറ്റുകുട്ട ആനിമേഷനുകൾ";
    "Match case" => "Groß-/Kleinschreibung beachten", "Respecter la casse", "Distinguir mayúsculas", "അക്ഷരവലുപ്പം പരിഗണിക്കുക";
    "Contains" => "Enthält", "Contient", "Contiene", "ഉൾക്കൊള്ളുന്നു";
    "Starts with" => "Beginnt mit", "Commence par", "Empieza por", "തുടങ്ങുന്നത്";
    "Ends with" => "Endet mit", "Se termine par", "Termina en", "അവസാനിക്കുന്നത്";
    "Exact name" => "Genauer Name", "Nom exact", "Nombre exacto", "കൃത്യമായ പേര്";
    "Wildcard pattern" => "Platzhaltermuster", "Motif avec jokers", "Patrón con comodines", "വൈൽഡ്കാർഡ് പാറ്റേൺ";
    "Extension" => "Dateierweiterung", "Extension", "Extensión", "ഫയൽ എക്സ്റ്റൻഷൻ";
    "Fuzzy" => "Unscharfe Suche", "Recherche approximative", "Búsqueda aproximada", "ഏകദേശ തിരച്ചിൽ";
    "Regular expression" => "Regulärer Ausdruck", "Expression régulière", "Expresión regular", "റെഗുലർ എക്സ്പ്രഷൻ";
    "All items" => "Alle Objekte", "Tous les éléments", "Todos los elementos", "എല്ലാ ഇനങ്ങളും";
    "Symbolic links" => "Symbolische Verknüpfungen", "Liens symboliques", "Enlaces simbólicos", "പ്രതീകാത്മക ലിങ്കുകൾ";
    "Search options" => "Suchoptionen", "Options de recherche", "Opciones de búsqueda", "തിരച്ചിൽ ഓപ്ഷനുകൾ";
    "Reset options" => "Optionen zurücksetzen", "Réinitialiser les options", "Restablecer opciones", "ഓപ്ഷനുകൾ പുനഃക്രമീകരിക്കുക";
    "Clear filters" => "Filter entfernen", "Effacer les filtres", "Borrar filtros", "ഫിൽട്ടറുകൾ നീക്കുക";
    "Save name filter" => "Namensfilter speichern", "Enregistrer le filtre de nom", "Guardar filtro de nombre", "പേര് ഫിൽട്ടർ സൂക്ഷിക്കുക";
    "Clear saved filters" => "Gespeicherte Filter löschen", "Effacer les filtres enregistrés", "Borrar filtros guardados", "സൂക്ഷിച്ച ഫിൽട്ടറുകൾ നീക്കുക";
    "Restart" => "Neu starten", "Redémarrer", "Reiniciar", "വീണ്ടും ആരംഭിക്കുക";
    "Find a command…" + "\tCtrl+Shift+P" => "Befehl suchen…", "Rechercher une commande…", "Buscar un comando…", "കമാൻഡ് കണ്ടെത്തുക…";
    "Keyboard shortcuts" => "Tastenkürzel", "Raccourcis clavier", "Atajos de teclado", "കീബോർഡ് കുറുക്കുവഴികൾ";
    "Customize folders…" => "Ordner anpassen…", "Personnaliser les dossiers…", "Personalizar carpetas…", "ഫോൾഡറുകൾ ക്രമീകരിക്കുക…";
    "Customize this folder…" => "Diesen Ordner anpassen…", "Personnaliser ce dossier…", "Personalizar esta carpeta…", "ഈ ഫോൾഡർ ക്രമീകരിക്കുക…";
    "No symbol" => "Kein Symbol", "Aucun symbole", "Sin símbolo", "ചിഹ്നമില്ല";
    "Default color" => "Standardfarbe", "Couleur par défaut", "Color predeterminado", "ഡിഫോൾട്ട് നിറം";
    "Tint folder background" => "Ordnerhintergrund einfärben", "Teinter le fond du dossier", "Teñir el fondo de la carpeta", "ഫോൾഡറിന്റെ പശ്ചാത്തലത്തിന് നിറം നൽകുക";
    "Star" => "Stern", "Étoile", "Estrella", "നക്ഷത്രം";
    "Photos" => "Fotos", "Photos", "Fotos", "ഫോട്ടോകൾ";
    "Cloud" => "Wolke", "Nuage", "Nube", "മേഘം";
    "Heart" => "Herz", "Cœur", "Corazón", "ഹൃദയം";
    "Music" => "Musik", "Musique", "Música", "സംഗീതം";
    "Documents" => "Dokumente", "Documents", "Documentos", "രേഖകൾ";
    "Video" => "Video", "Vidéo", "Vídeo", "വീഡിയോ";
    "Downloads" => "Downloads", "Téléchargements", "Descargas", "ഡൗൺലോഡുകൾ";
    "Customize toolbar…" => "Werkzeugleiste anpassen…", "Personnaliser la barre d’outils…", "Personalizar barra de herramientas…", "ടൂൾബാർ ക്രമീകരിക്കുക…";
    "Restore defaults" => "Vorgaben wiederherstellen", "Rétablir les valeurs par défaut", "Restablecer valores predeterminados", "സ്ഥിരസ്ഥിതിയിലേക്ക് മടങ്ങുക";
    "Manage action packs…" => "Aktionspakete verwalten…", "Gérer les packs d’actions…", "Gestionar paquetes de acciones…", "പ്രവർത്തന പാക്കുകൾ നിയന്ത്രിക്കുക…";
    "Custom actions…" => "Eigene Aktionen…", "Actions personnalisées…", "Acciones personalizadas…", "ഇഷ്ടാനുസൃത പ്രവർത്തനങ്ങൾ…";
    "Copy or resume to…" => "Kopieren oder fortsetzen nach…", "Copier ou reprendre vers…", "Copiar o reanudar en…", "പകർത്തുക അല്ലെങ്കിൽ തുടരുക…";
    "Terminal panel" + "\tCtrl+`" => "Terminalbereich", "Panneau du terminal", "Panel de terminal", "ടെർമിനൽ പാനൽ";
    "Extract archive here" => "Archiv hier entpacken", "Extraire l’archive ici", "Extraer archivo aquí", "ആർക്കൈവ് ഇവിടെ തുറന്നെടുക്കുക";
    "Compress to TAR" => "Als TAR komprimieren", "Compresser en TAR", "Comprimir en TAR", "TAR ആക്കി ചുരുക്കുക";
    "Compress to TAR.GZ" => "Als TAR.GZ komprimieren", "Compresser en TAR.GZ", "Comprimir en TAR.GZ", "TAR.GZ ആക്കി ചുരുക്കുക";
    "Compress to TAR.XZ" => "Als TAR.XZ komprimieren", "Compresser en TAR.XZ", "Comprimir en TAR.XZ", "TAR.XZ ആക്കി ചുരുക്കുക";
}

#[test]
fn english_unknown_keys_and_unsupported_languages_fall_back() {
    assert_eq!(translate(0, "Name"), "Name");
    assert_eq!(translate(99, "Home"), "Home");
    assert_eq!(translate(2, "Home.txt"), "Home.txt");
    assert_eq!(translate(1, "Open\tEnter"), "Öffnen\tEnter");
    assert_eq!(translate(2, "Name"), "Nom");
    assert_eq!(translate(3, "Size"), "Tamaño");
    assert_eq!(translate(4, "Folder"), "ഫോൾഡർ");
}

/// Keep the word order and agreement for each language together. The caller
/// supplies the formatted free space only when the current view has a volume.
pub(super) fn status(
    language: usize,
    total: usize,
    selected: usize,
    available: Option<&str>,
) -> String {
    let mut message = if selected == 0 {
        let singular = total == 1 || (language == 2 && total == 0);
        let noun = translate(language, if singular { "item" } else { "items" });
        format!("{total} {noun}")
    } else {
        match language {
            1 => format!("{selected} von {total} ausgewählt"),
            2 if selected == 1 => format!("1 élément sélectionné sur {total}"),
            2 => format!("{selected} éléments sélectionnés sur {total}"),
            3 if selected == 1 => format!("1 de {total} seleccionado"),
            3 => format!("{selected} de {total} seleccionados"),
            4 => format!("{total} ഇനങ്ങളിൽ {selected} എണ്ണം തിരഞ്ഞെടുത്തു"),
            _ => format!("{selected} of {total} selected"),
        }
    };
    if let Some(space) = available {
        message.push_str(", ");
        message.push_str(space);
        message.push(' ');
        message.push_str(translate(language, "available"));
    }
    message
}

#[test]
fn status_agrees_with_count_and_only_includes_supplied_space() {
    assert_eq!(status(0, 1, 0, None), "1 item");
    assert_eq!(
        status(1, 2, 1, Some("5 GB")),
        "1 von 2 ausgewählt, 5 GB verfügbar"
    );
    assert_eq!(status(2, 0, 0, None), "0 élément");
    assert_eq!(status(2, 2, 1, None), "1 élément sélectionné sur 2");
    assert_eq!(status(3, 4, 2, None), "2 de 4 seleccionados");
    assert_eq!(status(4, 4, 2, None), "4 ഇനങ്ങളിൽ 2 എണ്ണം തിരഞ്ഞെടുത്തു");
}
