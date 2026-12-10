## Web UI strings. Keys are identical in every language (cargo xtask i18n-check).
## French uses the informal "tu".

# --- General ---
ui-save = Enregistrer
ui-saved = Enregistré.
ui-cancel = Annuler
ui-close = Fermer
ui-create = Créer
ui-delete = Supprimer
ui-rename = Renommer
ui-remove = Retirer
ui-edit = Modifier
ui-open = Ouvrir
ui-done = Terminé
ui-manage = Gérer
ui-copy = Copier
ui-copied = Copié.
ui-copy-link = Copier le lien
ui-link = Lien
ui-download = Télécharger
ui-open-new-tab = Ouvrir dans un nouvel onglet
ui-loading = Chargement…
ui-load-more = Afficher la suite
ui-optional = (facultatif)
ui-name = Nom
ui-email = E-mail
ui-email-optional = E-mail (facultatif)
ui-password = Mot de passe
ui-new-password = Nouveau mot de passe
ui-current-password = Mot de passe actuel
ui-password-hint = Au moins 10 caractères.
ui-password-show = Afficher le mot de passe
ui-password-hide = Masquer le mot de passe
ui-language = Langue
ui-status = Statut
ui-status-active = Actif
ui-status-disabled = Désactivé
ui-role = Rôle
ui-level = Niveau d’accès
ui-folder = Dossier
ui-brain = Brain
ui-you = (toi)
ui-more = Plus
ui-more-actions = Autres actions
ui-new = Nouveau…
ui-details = Détails
ui-resize = Redimensionner l’explorateur
ui-secure-connection = connexion sécurisée
ui-days = { $n ->
        [one] { $n } jour
       *[other] { $n } jours
    }

# --- Relative times ---
ui-time-now = à l’instant
ui-time-minutes = il y a { $n } min
ui-time-hours = il y a { $n } h
ui-time-yesterday = hier
ui-time-days = il y a { $n } jours
ui-time-months = il y a { $n } mois
ui-time-years = { $n ->
        [one] il y a { $n } an
       *[other] il y a { $n } ans
    }

# --- Roles and access levels ---
ui-role-admin = Administrateur
ui-role-member = Membre
ui-role-guest = Invité
ui-role-admin-hint = Gère les membres, les brains et l’instance.
ui-role-member-hint = Peut recevoir des dossiers, partager ce qui lui appartient et inviter.
ui-role-guest-hint = Ne voit que ce qu’on partage avec lui ; ne peut pas inviter.
ui-role-of = Rôle de { $name }
ui-level-none = Aucun accès
ui-level-read = Lecture
ui-level-editor = Lecture et écriture
ui-level-owner = Propriétaire
ui-level-for = Niveau d’accès pour { $name }
ui-whole-brain = Tout le brain

# --- Sign-in, setup, invitation, password reset ---
ui-login-title = Connexion à { $instance }
ui-login-submit = Se connecter
ui-forgot-link = Mot de passe oublié ?
ui-forgot-title = Réinitialiser ton mot de passe
ui-forgot-hint = Indique ton adresse e-mail. Si un compte existe et que l’instance peut envoyer des messages, tu recevras un lien pour choisir un nouveau mot de passe.
ui-forgot-send = Envoyer le lien
ui-forgot-sent = Si cette adresse a un compte, un lien est en route. Rien reçu ? Demande un lien de réinitialisation à un administrateur.
ui-back-to-login = Retour à la connexion
ui-setup-title = Bienvenue sur Memex
ui-setup-hint = Crée le premier compte administrateur de cette instance.
ui-setup-no-key = Cette instance n’est pas encore configurée. Ouvre le lien de configuration affiché par l’installeur (ou dans le journal du serveur) : il contient la clé à usage unique qui prouve que tu gères ce serveur.
ui-setup-submit = Créer le compte administrateur
ui-invite-title = Rejoindre { $instance }
ui-invite-hint = { $inviter } t’invite.
ui-invite-hint-anon = Tu as reçu une invitation.
ui-invite-role = Ton rôle : { $role }.
ui-invite-submit = Créer mon compte
ui-invite-invalid-title = Invitation indisponible
ui-reset-title = Choisir un nouveau mot de passe
ui-reset-hint = Pour le compte { $email }.
ui-reset-submit = Changer mon mot de passe

# --- OAuth consent screen ---
ui-consent-title = { $client } veut accéder à ton brain « { $brain } »
ui-consent-title-many = { $client } veut accéder à tes brains
ui-consent-signed-in = Connecté en tant que { $name }
ui-consent-change = changer
ui-consent-read-write = Lecture et écriture
ui-consent-read = Lecture
ui-consent-not-shared = non partagé
ui-consent-explain = { $client } agira en ton nom et ne verra jamais plus que tes propres droits. Tu peux révoquer cet accès à tout moment dans IA connectées.
ui-consent-read-only-scope = Cette application n’a demandé que la lecture.
ui-consent-create-brains = Peut créer de nouveaux brains
ui-ai-create-brains = Peut créer des brains
ui-consent-redirect = Après ta réponse, tu seras renvoyé vers { $host }.
ui-consent-authorize = Autoriser
ui-consent-nothing = Tu n’as encore aucun brain à partager.
ui-consent-unknown-client = Une application
ui-consent-error-title = Cette demande de connexion ne peut pas aboutir
ui-consent-error-hint = Rien n’a été partagé. Tu peux fermer cette page et recommencer depuis l’application.
ui-consent-return = Retourner sur { $host }

# --- Shell ---
ui-main-navigation = Navigation principale
ui-explorer = Explorateur
ui-files = Fichiers
ui-search = Recherche
ui-graph = Graphe
ui-activity = Activité
ui-history = Historique
ui-members-sharing = Membres et partage
ui-settings = Réglages
ui-administration = Administration
ui-account = Compte
ui-sign-out = Se déconnecter
ui-home = Accueil
ui-commands = Commandes
ui-open-notes = Notes ouvertes
ui-close-tab = Fermer { $name }
ui-unsaved = Modifications non enregistrées
ui-unsaved-confirm = Cette note a des modifications non enregistrées. La fermer quand même ?
ui-saving = Enregistrement…
ui-toggle-details = Afficher ou masquer la colonne de détails
ui-toggle-explorer = Afficher ou masquer l’explorateur
ui-toggle-theme = Basculer entre thème sombre et clair
ui-toggle-edit = Basculer entre lecture et édition
ui-synced = Synchronisé
ui-offline = Hors ligne
ui-synced-lower = synchronisé
ui-offline-lower = hors ligne
ui-brains = Brains
ui-switch-brain = Changer de brain
ui-no-brain = Aucun brain
ui-new-brain = Nouveau brain
ui-new-brain-hint = Un brain est un espace séparé de dossiers et de notes, avec son propre partage.
ui-brain-name = Nom du brain
ui-no-brains = Pas encore de brain
ui-no-brains-hint = Crée ton premier brain pour commencer à écrire des notes.
ui-no-brains-guest = Rien n’a encore été partagé avec toi. Demande à la personne qui t’a invité.
ui-brain-missing = Ce brain n’existe pas, ou tu n’y as pas accès
ui-brain-missing-hint = Il a peut-être été supprimé, ou ton accès a été retiré.
ui-go-home = Retour à l’accueil
ui-toast-public-url = L’adresse de cette instance a changé : { $url }

# --- Explorer and file operations ---
ui-new-note = Nouvelle note
ui-new-folder = Nouveau dossier
ui-upload-files = Importer des fichiers
ui-move-to = Déplacer vers…
ui-share = Partager…
ui-restricted = Ce dossier a ses propres règles d’accès
ui-tree-empty = Ce brain est vide.
ui-actions-for = Actions pour { $name }
ui-create-in = Dans { $folder }
ui-move-title = Déplacer « { $name } »
ui-move-here = Déplacer ici
ui-filter-folders = Filtrer les dossiers
ui-move-none = Aucun dossier de destination.
ui-delete-title = Supprimer « { $name } » ?
ui-delete-file-confirm = Ce fichier sera supprimé pour tout le monde.
ui-delete-folder-confirm = { $n ->
        [one] Ce dossier et le { $n } fichier qu’il contient seront supprimés pour tout le monde.
       *[other] Ce dossier et les { $n } fichiers qu’il contient seront supprimés pour tout le monde.
    }
ui-delete-history-hint = Les versions précédentes restent dans l’historique du brain.
ui-toast-uploaded = { $n ->
        [one] { $n } fichier importé.
       *[other] { $n } fichiers importés.
    }

# --- Notes ---
ui-breadcrumb = Emplacement
ui-properties = Propriétés
ui-mode-edit = Modifier
ui-mode-read = Mode lecture
ui-read-only = Lecture seule
ui-read-only-hint = Tu peux lire cette note mais pas la modifier.
ui-note-empty = Cette note est vide. Passe en édition pour commencer à écrire.
ui-note-empty-ro = Cette note est vide.
ui-note-missing = Cette note n’existe pas
ui-create-note = Créer cette note
ui-create-missing = « { $name } » n’existe pas encore. La créer ?
ui-link-unresolved = « { $name } » n’existe pas encore.
ui-presence-editing = { $name } écrit…
ui-toast-merged = Quelqu’un d’autre a modifié cette note : les deux modifications ont été fusionnées.
ui-toast-conflict = Ta modification chevauche celle de quelqu’un d’autre. Ta version a été enregistrée dans une copie.
ui-toast-conflict-open = Ouvrir la copie
ui-version-restore = Restaurer cette version
ui-version-restored = Version restaurée.
ui-viewer-pdf = Document PDF
ui-viewer-unknown = Pas d’aperçu pour ce type de fichier

# --- Right column ---
ui-backlinks = Liens entrants
ui-backlinks-none = Aucune note ne pointe ici pour l’instant.
ui-outgoing = Liens sortants
ui-unresolved = Liens non résolus
ui-unresolved-hint = Cette note n’existe pas encore
ui-history-none = Pas encore d’historique.
ui-show-all = Tout afficher ({ $n })
ui-deleted = supprimé
ui-via = { $author } via { $client }
ui-connected-ais = IA connectées
ui-ais-none = Aucune IA n’est connectée à ton compte.
ui-ais-how = Connecter une IA
ui-ai-active = actif
ui-ai-never = jamais utilisé
ui-activity-none = Rien n’a encore changé.
ui-activity-all = Toute l’activité

# --- Folder and home screens ---
ui-notes = Notes
ui-folders = Dossiers
ui-recently-changed = Récemment modifiées
ui-notes-count = { $n ->
        [one] { $n } note
       *[other] { $n } notes
    }
ui-resume = Reprendre
ui-changed-ago = modifiée { $ago }
ui-ai-changed-today = { $n ->
        [one] { $name } a modifié { $n } note aujourd’hui
       *[other] { $name } a modifié { $n } notes aujourd’hui
    }
ui-private = privé
ui-search-placeholder = Rechercher dans tes notes
ui-folder-empty = Ce dossier est vide
ui-folder-empty-hint = Crée une note, ou dépose des fichiers dans l’explorateur.
ui-folder-empty-ro = Rien n’a encore été ajouté ici.

# --- Command palette and search ---
ui-palette = Palette de commandes
ui-palette-placeholder = Aller à une note, chercher, ou taper > pour les commandes
ui-palette-results = Résultats
ui-palette-notes = Notes
ui-palette-search = Dans le texte
ui-palette-commands = Commandes
ui-palette-empty = Aucun résultat.
ui-palette-navigate = naviguer
ui-palette-open = ouvrir
ui-open-graph = Ouvrir le graphe
ui-profile-open = Ouvrir la note de profil
ui-profile-create = Créer la note de profil
ui-profile-note-title = Profil
ui-profile-note-hint = Qui je suis, sur quoi je travaille, et comment je veux que les assistants IA travaillent avec moi. Les assistants connectés lisent cette note en premier.
ui-open-search = Chercher dans les notes
ui-switch-language = Passer en { $language }
ui-switch-to-brain = Passer au brain « { $brain } »
ui-searching = Recherche…
ui-search-in = Recherche plein texte dans « { $brain } ».
ui-search-count = { $n ->
        [one] { $n } résultat
       *[other] { $n } résultats
    }
ui-search-none = Aucun résultat
ui-search-none-hint = Essaie d’autres mots, ou moins de mots.

# --- Graph ---
ui-graph-label = { $nodes } notes, { $links } liens
ui-graph-scope = Étendue du graphe
ui-graph-all = Tout le brain
ui-graph-local = Local · { $n }
ui-graph-local-hint = Seulement les notes à ce nombre de liens de la note courante
ui-graph-folder = Filtrer par dossier
ui-graph-all-folders = Tous les dossiers
ui-graph-fit = Ajuster
ui-graph-empty = Aucune note à afficher
ui-graph-empty-hint = Relie des notes avec des [[liens wiki]] et elles apparaîtront ici.
ui-graph-list = Notes du graphe
ui-graph-legend = Dossiers
ui-graph-root = À la racine
ui-graph-legend-hint = Clique pour masquer ou afficher ce dossier ; double-clique pour l’afficher seul
ui-graph-show-all = Tout afficher

# --- Sharing ---
ui-share-title = Partager « { $folder } »
ui-share-explain = Choisis qui peut ouvrir ce dossier et ce qu’il peut y faire. Tout son contenu suit, sauf si un sous-dossier a ses propres règles.
ui-share-direct = Personnes ayant accès à ce dossier
ui-share-direct-none = Personne n’a été ajouté sur ce dossier lui-même.
ui-share-inherited = Hérité des dossiers parents
ui-share-deeper = Règles sur des sous-dossiers
ui-share-from = depuis { $folder }
ui-share-person = Personne
ui-share-pick = Choisir une personne…
ui-share-add = Ajouter
ui-share-updated = Partage mis à jour.
ui-share-rules = La règle la plus proche d’une note l’emporte : un droit donné sur un sous-dossier remplace celui hérité d’au-dessus. « Aucun accès » masque un sous-dossier à quelqu’un qui voit le reste. Un dossier qui a ses propres règles affiche un cadenas.
ui-share-invite-new = Inviter une nouvelle personne dans ce dossier
ui-share-invite-hint = Crée une invitation pour un invité qui ne verra que ce dossier.
ui-share-brain = Partager tout le brain…
ui-sharing-in = Partage dans « { $brain } »
ui-sharing-hint = Droits donnés sur les dossiers dont tu es propriétaire dans ce brain.
ui-sharing-none = Rien n’est encore partagé. Fais un clic droit sur un dossier et choisis « Partager… ».

# --- Members and invitations ---
ui-admin-members = Membres
ui-admin-invitations = Invitations
ui-member-since = Arrivée
ui-member-disable = Désactiver
ui-member-enable = Activer
ui-member-reset-link = Lien de réinitialisation
ui-member-reset-explain = Envoie ce lien à { $name } : il lui permet de choisir un nouveau mot de passe. Il ne fonctionne qu’une fois.
ui-member-delete-confirm = Le compte sera supprimé. Ses notes restent dans les brains.
ui-member-deleted = Membre supprimé.
ui-invite-someone = Inviter quelqu’un
ui-invitation-hint = Une invitation est un lien. La personne qui l’ouvre crée elle-même son compte.
ui-invitation-expiry = Valable
ui-invitation-uses = Utilisations
ui-invitation-grants = Accès donnés
ui-invitation-grants-hint = Dossiers que le nouveau compte pourra ouvrir tout de suite. Tu pourras en ajouter depuis « Partager… ».
ui-invitation-add-grant = Ajouter un dossier
ui-invitation-send = Envoyer l’invitation par e-mail
ui-invitation-send-unavailable = aucun canal e-mail n’est configuré
ui-invitation-create = Créer l’invitation
ui-invitation-created = Invitation créée
ui-invitation-once = Copie ce lien maintenant : il n’est affiché qu’une seule fois.
ui-invite-sent = L’invitation a été envoyée par e-mail.
ui-invitation-none = Aucune invitation pour l’instant.
ui-invitation-revoked = Révoquée
ui-invitation-used = Utilisée
ui-invitation-expired = Expirée
ui-revoke = Révoquer

# --- Administration ---
ui-admin-instance = Instance
ui-instance-name = Nom de l’instance
ui-allow-member-brains = Les membres peuvent créer des brains
ui-public-url = Adresse publique
ui-public-url-configured = Définie dans la configuration du serveur.
ui-public-url-detected = Détectée d’après cette requête (non définie dans la configuration).
ui-brain-id = Identifiant
ui-brain-rename = Renommer le brain
ui-brain-rename-hint = Les liens continuent de fonctionner : l’identifiant dans les adresses ne change pas.
ui-brain-delete = Supprimer ce brain
ui-brain-deleted = Brain supprimé.
ui-brain-delete-warning = { $n ->
        [one] Ce brain et son { $n } fichier seront supprimés pour tout le monde. Impossible d’annuler depuis ici.
       *[other] Ce brain et ses { $n } fichiers seront supprimés pour tout le monde. Impossible d’annuler depuis ici.
    }
ui-brain-delete-type = Tape « { $name } » pour confirmer
ui-admin-channels = Canaux de notification
ui-channels-hint = Comment cette instance envoie les invitations, les réinitialisations de mot de passe et les alertes.
ui-channels-none = Aucun canal pour l’instant. Sans canal, les liens se transmettent à la main.
ui-channel-add = Ajouter un canal…
ui-channel-name = Nom du canal
ui-channel-secret-kept = •••••• (inchangé)
ui-channel-test = Envoyer un test
ui-channel-test-to = Destinataire du test
ui-channel-test-ok = Test envoyé : le canal fonctionne.
ui-channel-test-failed = Le test a échoué :
ui-channel-delete-confirm = Supprimer le canal « { $name } » ?
ui-admin-updates = Mises à jour
ui-update-current = Version installée
ui-update-latest = Dernière version
ui-update-available = mise à jour disponible
ui-update-uptodate = à jour
ui-update-notes = Notes de version
ui-update-checked = Dernière vérification
ui-update-never = jamais
ui-update-mode = Mode de mise à jour
ui-update-mode-auto = Automatique : installer les nouvelles versions
ui-update-mode-notify = Notifier : prévenir les administrateurs
ui-update-mode-manual = Manuel : ne rien faire
ui-update-check = Vérifier maintenant
ui-update-install = Installer la mise à jour
ui-update-confirm = Installer la mise à jour maintenant ? Le serveur redémarre et sera indisponible un instant.
ui-update-restarting = Le serveur redémarre. Cette page se recharge toute seule à son retour.
ui-update-timeout = Le serveur n’est pas revenu à temps. Regarde ses journaux.
ui-update-manual-hint = Cette installation ne peut pas se mettre à jour seule (elle n’a pas été installée par l’installeur, ou son emplacement est en lecture seule). Mets-la à jour comme tu l’as installée.
ui-admin-audit = Journal d’audit
ui-audit-hint = Qui a fait quoi sur cette instance : connexions, partages, administration. Tant que les inscriptions sont ouvertes, les entrées sur les brains des autres indiquent qu’il s’est passé quelque chose, sans le brain, le dossier ni la personne.
ui-audit-none = Rien d’enregistré pour l’instant.
ui-audit-when = Quand
ui-audit-who = Qui
ui-audit-action = Action
ui-audit-target = Cible
ui-audit-detail = Détail

# --- User settings ---
ui-settings-profile = Profil
ui-settings-notifications = Notifications
ui-settings-appearance = Apparence
ui-email-change-hint = Changer d’adresse e-mail demande ton mot de passe.
ui-password-change = Changer le mot de passe
ui-password-change-hint = Tes autres sessions seront déconnectées.
ui-password-changed = Mot de passe changé.
ui-notif-contacts = Où te joindre
ui-notif-contacts-hint = Chaque canal a besoin de son type d’adresse.
ui-notif-matrix = Quoi recevoir, et où
ui-notif-defaults = Si rien n’est coché, les réglages par défaut s’appliquent : les messages importants t’arrivent par le premier canal possible.
ui-notif-event = Évènement
ui-notif-no-channel = Aucun canal de notification
ui-notif-no-channel-hint = Un administrateur doit d’abord configurer un canal (e-mail, Telegram…).
ui-ais-explain = Les applications qui agissent en ton nom. Chacune ne voit que les dossiers cochés lors de sa connexion, jamais plus que tes propres droits.
ui-ais-how-text = Dans ton application d’IA (Claude, Claude Code, Cursor…), ajoute un connecteur personnalisé ou un serveur MCP avec cette adresse. Un écran de consentement s’ouvre ici, où tu choisis les dossiers.
ui-ai-connected-on = connectée { $when }
ui-ai-last-used = dernière utilisation { $when }
ui-ai-revoke-confirm = Révoquer l’accès de { $name } ? Il devra redemander.
ui-ai-revoked = Accès révoqué.
ui-theme = Thème
ui-theme-dark = Thème sombre
ui-theme-light = Thème clair
ui-theme-hint = Le thème sombre est celui par défaut. Ton choix est mémorisé sur cet appareil.

# --- History and diff ---
ui-history-open = Ouvrir l’historique
ui-history-of = Historique de « { $name } »
ui-history-versions = Versions
ui-history-count = { $n ->
        [one] { $n } version
       *[other] { $n } versions
    }
ui-history-unavailable = Aucun historique disponible
ui-history-unavailable-hint = Rien n’a été enregistré à cet emplacement, ou tu n’y as pas accès. Seuls les propriétaires d’un dossier peuvent lire l’historique d’un fichier qui n’existe plus.
ui-today = Aujourd’hui
ui-via-web = web
ui-via-mcp = connexion IA
ui-via-sync = synchronisation
ui-via-cli = ligne de commande
ui-via-other = autre
ui-via-client = via { $client }
ui-version-current = actuelle
ui-version-created = création
ui-version-nothing = Rien (avant que le fichier existe)
ui-compare-from = De
ui-compare-to = à
ui-compare-current = Comparer avec la version actuelle
ui-diff-layout = Disposition de la comparaison
ui-diff-unified = Unifiée
ui-diff-split = Côte à côte
ui-diff-unchanged = { $n ->
        [one] Afficher { $n } ligne inchangée
       *[other] Afficher { $n } lignes inchangées
    }
ui-diff-stats = { $added } ajoutées, { $removed } supprimées
ui-diff-same = Ces deux versions sont identiques.
ui-diff-newline = Seul le saut de ligne final diffère.
ui-diff-truncated = La comparaison est trop longue pour être affichée en entier.
ui-diff-binary = Ce fichier n’est pas du texte : ses versions peuvent être téléchargées ou restaurées, pas comparées.
ui-diff-text = Texte
ui-restore-title = Restaurer cette version ?
ui-restore-explain = Le contenu de cette version devient la version la plus récente du fichier. Rien n’est effacé : l’historique garde toutes les versions, y compris l’actuelle.

# --- Search modes and semantic search ---
ui-search-mode = Mode de recherche
ui-search-mode-hybrid = Hybride
ui-search-mode-keyword = Mots exacts
ui-search-mode-semantic = Par le sens
ui-search-by-meaning = par le sens
ui-search-try-semantic = Essayer « Par le sens »
ui-admin-semantic = Recherche sémantique
ui-semantic-explain = Retrouve les notes par leur sens, pas seulement par les mots qu’elles contiennent. Le modèle tourne sur ton serveur : rien n’est envoyé ailleurs.
ui-semantic-enable = Activer la recherche sémantique
ui-semantic-model-meta = { $size } · { $dimensions } dimensions · licence { $license }
ui-semantic-installed = installé
ui-semantic-not-installed = non installé
ui-semantic-downloading = Téléchargement du modèle…
ui-semantic-verifying = Vérification du modèle…
ui-semantic-install-failed = Le modèle n’a pas pu être installé :
ui-semantic-indexing = Indexation : { $done } notes sur { $total }
ui-semantic-indexed = { $done } notes indexées sur { $total } ({ $chunks } passages)
ui-semantic-reindex = Reconstruire l’index
ui-semantic-reindex-confirm = Reconstruire tout l’index sémantique ? La recherche par le sens est incomplète pendant l’opération.
ui-semantic-reindex-started = Indexation lancée.
ui-semantic-purge = Supprimer l’index et le modèle
ui-semantic-purge-confirm = Supprimer l’index sémantique et le modèle téléchargé ? Les notes ne sont pas touchées.
ui-semantic-purged = Index et modèle supprimés.
ui-semantic-purge-hint = La suppression libère l’espace disque. Les notes et la recherche par mots exacts ne sont pas concernées.
ui-semantic-unavailable = Indisponible sur ce serveur
ui-semantic-unavailable-hint = Cette version du serveur n’inclut pas la recherche sémantique.

# --- Desktop and mobile app ---
ui-back = Retour
ui-continue = Continuer
ui-change = Modifier…
ui-connect-steps = Étapes
ui-connect-welcome = Bienvenue dans Memex
ui-connect-welcome-hint = Cette application garde tes notes sur cet appareil, en simples fichiers, et peut les synchroniser avec un serveur Memex. Quelques questions et c’est prêt.
ui-connect-start = Commencer
ui-connect-server-title = Où vivent tes notes ?
ui-connect-server-hint = Son adresse, comme tu la tapes dans un navigateur. Tu peux aussi coller un lien d’invitation.
ui-connect-server = Adresse du serveur
ui-connect-server-invalid = Cela ne ressemble pas à une adresse de serveur.
ui-connect-insecure = Cette adresse n’est pas chiffrée (http). Ton mot de passe et tes notes circuleraient en clair : ne continue que sur un réseau de confiance.
ui-connect-invitation-found = Lien d’invitation reconnu : l’étape suivante est préremplie.
ui-connect-signin-title = Comment te connectes-tu ?
ui-connect-have-account = J’ai un compte
ui-connect-have-account-hint = Connecte-toi avec ton e-mail et ton mot de passe.
ui-connect-have-invitation = J’ai un lien d’invitation
ui-connect-have-invitation-hint = Crée ton compte à partir du lien reçu.
ui-connect-new-server = J’installe un nouveau serveur
ui-connect-new-server-hint = Crée le premier administrateur avec la clé affichée par l’installeur.
ui-connect-invitation = Lien ou code d’invitation
ui-connect-setup-key = Clé d’installation
ui-connect-setup-key-hint = Affichée par l’installeur, et dans le journal du serveur.
ui-connect-submit = Se connecter
ui-connect-connecting = Connexion…
ui-connect-folder-title = Où ranger tes notes sur cet appareil ?
ui-connect-folder-hint = Les notes sont de simples fichiers Markdown dans ce dossier : tu peux les ouvrir avec d’autres outils, comme Obsidian.
ui-connect-sync-title = Récupération de tes notes…
ui-connect-sync-done = Tout est là
ui-connect-sync-hint = La première synchronisation copie tes brains sur cet appareil. Tu peux commencer avant la fin.
ui-connect-sync-none = Pas encore de brain.
ui-connect-open = Ouvrir mon brain
ui-connect-open-early = Ouvrir pendant la synchronisation
ui-sync-title = Synchronisation
ui-sync-idle = À jour
ui-sync-syncing = Synchronisation…
ui-sync-offline = Hors ligne
ui-sync-error = Erreur de synchronisation
ui-sync-waiting = En attente de la première synchronisation
ui-sync-pending = { $n ->
        [one] { $n } modification à envoyer
       *[other] { $n } modifications à envoyer
    }
ui-sync-conflicts = { $n ->
        [one] { $n } conflit
       *[other] { $n } conflits
    }
ui-sync-offline-banner = Tu es hors ligne — les modifications sont enregistrées sur cet ordinateur et seront synchronisées au retour de la connexion.
ui-sync-now = Synchroniser maintenant
ui-sync-open-folder = Ouvrir le dossier
ui-sync-last = Dernière synchronisation { $when }
ui-sync-never = Jamais synchronisé
ui-conflicts = Conflits
ui-conflicts-hint = Le même passage a été modifié ici et sur le serveur. Ta version a été gardée dans une copie.
ui-conflict-resolve = Résoudre
ui-conflict-title = Conflit dans « { $name } »
ui-conflict-explain = À gauche : la version du serveur. À droite : la tienne, gardée dans une copie. Choisis ce que la note devient.
ui-conflict-theirs = Sur le serveur
ui-conflict-mine = La mienne
ui-conflict-keep-mine = Garder la mienne
ui-conflict-keep-theirs = Garder la leur
ui-conflict-keep-both = Garder les deux
ui-conflict-open-copy = Ouvrir ma copie
ui-conflict-resolved = Conflit résolu.
ui-conflict-copy-suffix = ma version
ui-needs-connection = Connexion nécessaire.
ui-needs-connection-hint = Cet écran dialogue avec le serveur. Il refonctionnera au retour de la connexion ; tes notes restent disponibles entre-temps.
ui-settings-device = Cet appareil
ui-device-server = Serveur
ui-device-folder = Dossier des notes
ui-device-version = Version de l’application
ui-device-up-to-date = Tu es à jour.
ui-device-update-available = La version { $version } est disponible.
ui-device-update-available-unknown = Une nouvelle version est disponible.
ui-device-update-failed = La recherche de mise à jour n’a pas répondu. Réessaie plus tard.
ui-device-update-store = Les mises à jour viennent de la boutique ou du gestionnaire de paquets qui a installé cette application.
ui-file-saved = Fichier enregistré.
ui-file-save-failed = Le fichier n’a pas pu être enregistré.
ui-moved = déplacé
ui-moved-from = Déplacé depuis { $path }
ui-moved-to = Déplacé vers { $path }
ui-delete-account = Supprimer mon compte
ui-delete-account-hint = Ferme définitivement ton compte sur ce serveur.
ui-delete-account-explain = Ton compte, tes sessions, tes IA connectées et tes réglages de notification sont supprimés, ainsi que les brains que tu as créés. Les notes que tu as écrites dans les brains d’autres personnes y restent. C’est irréversible.
ui-delete-account-type = Tape ton adresse e-mail ({ $email }) pour confirmer
ui-delete-account-confirm = Supprimer définitivement mon compte
ui-delete-account-unavailable = La suppression de compte n’est pas disponible sur ce serveur. Demande à un administrateur.
ui-delete-account-last-admin = Tu es le dernier administrateur. Nomme d’abord un autre administrateur, puis supprime ton compte.
ui-device-disconnect = Se déconnecter de cet espace
ui-device-disconnect-hint = Arrête la synchronisation de cet espace et déconnecte l’application de son serveur.
ui-device-disconnect-explain = Cet espace ne sera plus synchronisé. Rien ne change sur le serveur.
ui-format = Mise en forme
ui-format-heading = Titre
ui-format-bold = Gras
ui-format-italic = Italique
ui-format-list = Liste
ui-format-task = Tâche
ui-format-link = Lien vers une note

# --- Open registration ---
ui-signup-link = Créer un compte
ui-signup-title = Crée ton compte sur { $instance }
ui-signup-hint = Nous t’enverrons un lien pour confirmer ton adresse e-mail. Tu pourras te connecter une fois le lien ouvert.
ui-signup-submit = Créer mon compte
ui-signup-have-account = J’ai déjà un compte
ui-signup-leave-empty = Laisse ce champ vide
ui-signup-accept = J’accepte les conditions de ce service :
ui-signup-terms = conditions d’utilisation
ui-signup-privacy = politique de confidentialité
ui-signup-closed-title = Les inscriptions sont fermées
ui-signup-closed = Cette instance n’accepte pas les inscriptions. Demande une invitation à l’un de ses membres.
ui-signup-sent-title = Regarde ta boîte de réception
ui-signup-sent = Nous avons envoyé un lien à { $email }. Ouvre-le pour confirmer ton adresse, puis connecte-toi. Le lien fonctionne pendant 24 heures.
ui-verify-resend = Renvoyer le lien
ui-verify-resent = Si un compte attend cette adresse, un nouveau lien est en route.
ui-verify-title = Confirme ton adresse
ui-verify-hint = Saisis le mot de passe de ton compte sur { $instance } (celui que tu as choisi à l’inscription), puis appuie sur le bouton pour confirmer cette adresse e-mail. Si tu n’es pas à l’origine de cette demande, ferme cette page : il ne se passera rien.
ui-verify-wrong-password = Mot de passe incorrect. Saisis celui que tu as choisi pour ce compte.
ui-verify-confirm = Confirmer mon adresse
ui-verify-done-title = Ton adresse est confirmée
ui-verify-done = { $email } est confirmée. Tu peux te connecter avec.
ui-verify-continue = Continuer
ui-verify-failed-title = Ce lien ne fonctionne plus
ui-verify-failed = Il a déjà servi, ou il a expiré. Connecte-toi, ou demande un nouveau lien depuis la page de connexion.
ui-email-pending = Nous avons envoyé un lien à { $email }. Ton adresse changera une fois le lien ouvert.
ui-status-unverified = Adresse non confirmée

# --- Hosting settings ---
ui-admin-hosting = Inscriptions et limites
ui-admin-hosting-hint = Pour une instance que des personnes que tu ne connais pas peuvent rejoindre. Tant que les inscriptions sont ouvertes, les membres ne voient pas la liste des comptes : ils partagent un dossier en tapant l’adresse e-mail exacte d’une personne.
ui-registration = Inscriptions
ui-registration-closed = Fermées : sur invitation uniquement
ui-registration-open = Ouvertes : tout le monde peut créer un compte
ui-registration-hint = Les nouveaux comptes sont des membres et doivent confirmer leur adresse e-mail. Ouvrir les inscriptions permet aussi aux membres de créer des brains.
ui-registration-needs-email = Les inscriptions ouvertes ont besoin d’un canal e-mail, pour envoyer les liens de confirmation. Ajoutes-en un ici :
ui-max-accounts = Nombre maximal de comptes
ui-max-brains = Brains par membre
ui-max-storage = Stockage par membre (Mio)
ui-limit-hint = 0 signifie pas de limite. Les administrateurs ne sont pas limités.
ui-limit-invalid = Une limite est un nombre entier, 0 ou plus.
ui-terms-url = Conditions d’utilisation (lien)
ui-privacy-url = Politique de confidentialité (lien)
ui-legal-hint = Une fois renseignés, la page d’inscription affiche ces liens avec une case à cocher.

# --- Protection de la connexion ---
ui-admin-signin = Protection de la connexion
ui-admin-signin-hint = Les connexions échouées sont comptées par adresse cliente et par compte ; les connexions réussies ne le sont pas. Au-delà d'une limite, la connexion est refusée jusqu'à ce que le plus ancien échec soit plus vieux que la fenêtre.
ui-login-attempts = Connexions échouées par adresse
ui-login-attempts-hint = À augmenter quand beaucoup de personnes partagent une adresse (un bureau, une école).
ui-login-account-attempts = Connexions échouées par compte
ui-login-account-attempts-hint = C'est ce qui borne la recherche d'un mot de passe : à garder bas.
ui-login-window = Fenêtre (minutes)
ui-login-limit-invalid = Les nombres vont de 1 à 100 000 ; la fenêtre de 1 à 1 440 minutes.

# --- Usage and leaving ---
ui-usage = Utilisation et données
ui-usage-hint = Ce qui compte, c’est la taille des fichiers des brains que tu as créés, y compris ce que d’autres y écrivent. Les brains partagés avec toi comptent pour leur propriétaire.
ui-usage-brains = Brains que tu possèdes
ui-usage-storage = Stockage
ui-usage-of = { $used } sur { $max }
ui-usage-unlimited = { $used } (pas de limite)
ui-usage-none = Tu ne possèdes aucun brain.
ui-usage-export-hint = Télécharge une archive (.tar.gz) d’un brain pour garder une copie de tout son contenu.
ui-delete-account-brains = Supprimés avec ton compte, pour toutes les personnes avec qui ils sont partagés : { $names }. Télécharge d’abord leur archive si tu veux les garder.

# --- Sharing by e-mail ---
ui-share-email = Adresse e-mail de la personne
ui-share-send = Partager
ui-share-email-hint = Tape l’adresse exacte. Une personne qui n’a pas encore de compte est invitée à en créer un, et trouve le dossier une fois son adresse confirmée.
ui-share-email-done = C’est fait. { $email } reçoit un e-mail.
ui-share-pending = En attente d’un compte
ui-share-pending-hint = Ces adresses n’ont pas encore créé ou confirmé leur compte. Un partage que personne ne récupère est abandonné au bout de 30 jours.

# --- Help and feedback ---
ui-help-feedback = Aide et retours
ui-report-bug = Signaler un bug
ui-suggest-idea = Proposer une idée

ui-member-usage = Utilisation
ui-member-usage-value = { $n ->
        [one] { $n } brain · { $size }
       *[other] { $n } brains · { $size }
    }
ui-admin-private-brains = Brains des autres personnes
ui-admin-private-brains-hint = Tout le monde peut s’inscrire sur cette instance : être administrateur n’ouvre donc pas les brains des autres. Tu vois les tiens et ceux partagés avec toi. C’est une règle de l’application ; la personne qui contrôle le serveur peut toujours lire les fichiers sur son disque.
ui-admin-remove-brain-address = Adresse du brain, ou un lien vers lui
ui-admin-remove-brain-hint = Pour retirer un contenu qui ne doit pas être hébergé ici, tu peux supprimer un brain sans l’ouvrir. Ses fichiers vont dans le dossier corbeille du serveur.
ui-admin-remove-brain-confirm = Le brain « { $address } » et ses fichiers seront supprimés pour tout le monde. Impossible d’annuler depuis ici.
ui-admin-instance-brains = Tous les brains de cette instance
ui-admin-instance-brains-hint = Chaque brain hébergé ici, et à qui il appartient. « Privé » signale un brain créé pendant que les inscriptions étaient ouvertes, ou par un compte créé à ce moment-là : les administrateurs voient son nom et ses propriétaires, jamais son contenu. Seuls les brains que tu peux ouvrir sont des liens.
ui-admin-instance-brains-none = Pas encore de brain.
ui-admin-brain-owners = Propriétaires
ui-admin-brain-private = Privé
ui-admin-brain-private-hint = Créé pendant que les inscriptions étaient ouvertes, ou par un compte créé à ce moment-là : les administrateurs voient son nom et ses propriétaires, jamais son contenu.
ui-registration-admins-hint = Tant que les inscriptions sont ouvertes, les administrateurs ne voient pas les brains des autres ; les fermer leur rend cet accès aussitôt. Le changement est inscrit au journal d’audit.

ui-connect-mode-hint = Choisis où vivent tes notes. Avec un serveur, elles y sont conservées, avec une copie sur cet appareil qui reste lisible hors ligne. En mode local, elles n’existent que sur cet appareil.
ui-connect-mode-hosted = Hébergé par OpenMemex
ui-connect-mode-hosted-hint = L’instance officielle ({ $host }). Rien à installer ni à saisir : connecte-toi, ou crée un compte.
ui-connect-mode-self = Auto-hébergé
ui-connect-mode-self-hint = Ton propre serveur Memex, ou celui de ton équipe. Tu donnes son adresse.
ui-connect-hosted-signup-hint = Pas encore de compte ? Crée-le dans ton navigateur, confirme ton adresse e-mail, puis connecte-toi ici.
ui-connect-hosted-signup = Créer un compte sur { $host }
ui-connect-hosted-unreachable = { $host } est injoignable pour le moment. Vérifie ta connexion, ou réessaie plus tard.
ui-device-change-server-hint = Pour utiliser un autre serveur ou un autre compte, ajoute un espace : ceux que tu as restent tels quels.
ui-connect-mode-local = Local
ui-connect-mode-local-hint = Sur cet appareil uniquement. Ni serveur ni compte ; fonctionne hors ligne.
ui-connect-local-name = Ton nom (facultatif)
ui-connect-local-name-hint = Affiché dans l’historique de tes notes. Il reste sur cet appareil.
ui-connect-local-start = Démarrer en mode local
ui-connect-folder-hint-local = Tes notes sont de simples fichiers Markdown dans ce dossier, un sous-dossier par brain. Tu peux les ouvrir avec d’autres outils, comme Obsidian : l’application reprend ce qu’ils modifient.
ui-local-title = Mode local
ui-local-badge = Sur cet appareil uniquement
ui-local-explain = Tes notes sont de simples fichiers Markdown dans un dossier de cet appareil. Rien n’en sort : il n’y a ni serveur ni compte.
ui-local-limits = Pas de partage, pas d’invitations et pas d’accès depuis un autre appareil.
ui-local-ai = Les assistants IA qui tournent sur cet appareil peuvent se connecter, une fois l’accès IA activé dans « Cet appareil ». Depuis ailleurs, seulement si tu ouvres un tunnel.
ui-ai-title = Assistants IA
ui-ai-explain = Les assistants IA qui tournent sur cet ordinateur (Claude Code, Cursor, Claude Desktop…) peuvent lire et écrire tes notes via MCP. Chacun demande d’abord : tu l’approuves dans cette application et tu choisis les dossiers qu’il peut utiliser.
ui-ai-enable = Laisser les assistants IA de cet appareil se connecter
ui-ai-device-only = Joignable uniquement depuis cet appareil. L’adresse ci-dessous répond aux programmes qui tournent sur cet ordinateur ; rien d’autre sur le réseau ne peut l’atteindre.
ui-ai-address = Adresse à donner à l’assistant (serveur MCP, HTTP)
ui-ai-how = L’assistant ouvre une page dans ton navigateur et sa demande apparaît dans cette application. Rien n’est accordé tant que tu ne l’as pas approuvée ici.
ui-ai-off = L’accès IA est désactivé : aucun assistant ne peut se connecter, même depuis cet appareil.
ui-ai-off-hint = Active-le dans « Cet appareil ».
ui-ai-mobile = Les assistants IA se connectent à Memex sur un ordinateur. En mode local sur un téléphone ou une tablette, ils ne peuvent pas atteindre ces notes.
ui-ais-none-local = Aucune IA n’est connectée à cet appareil.
ui-ai-waiting = En attente de ta réponse
ui-ai-request = { $client } demande à utiliser tes notes
ui-ai-request-device = Demandé depuis cet appareil
ui-ai-request-remote = Demandé depuis Internet, par le tunnel
ui-ai-request-code = Code affiché dans le navigateur : { $code }
ui-ai-review = Examiner
ui-ai-approved-title = Accès approuvé
ui-ai-approved = { $client } peut maintenant utiliser ce que tu as choisi. La page du navigateur continue toute seule. Tu peux révoquer cet accès dans « IA connectées ».
ui-ai-refused-title = Accès refusé
ui-ai-refused = Rien n’a été partagé avec { $client }.
ui-ai-back = Retour à mes notes
ui-ai-tunnel-title = Depuis Internet (tunnel)
ui-ai-tunnel-explain = Fermé tant que tu ne l’ouvres pas. Un tunnel donne à cet appareil une adresse publique, pour qu’un assistant qui tourne ailleurs (dans un navigateur, sur un autre ordinateur) puisse l’atteindre. Il utilise cloudflared, de Cloudflare.
ui-ai-cloudflared-missing = cloudflared n’est pas installé sur cet ordinateur. Memex ne le télécharge pas : installe-le depuis Cloudflare, puis reviens ici.
ui-ai-cloudflared-link = Installer cloudflared
ui-ai-tunnel-quick = Temporaire
ui-ai-tunnel-quick-hint = Une adresse aléatoire, sans compte Cloudflare. Elle change à chaque démarrage du tunnel.
ui-ai-tunnel-named = Permanent
ui-ai-tunnel-named-hint = Ton propre tunnel Cloudflare, avec une adresse fixe. Dans Cloudflare, fais pointer son nom d’hôte public vers { $origin }.
ui-ai-tunnel-hostname = Nom d’hôte public
ui-ai-tunnel-token = Jeton du tunnel
ui-ai-tunnel-token-saved = Un jeton est enregistré sur cet appareil. Laisse vide pour le garder.
ui-ai-tunnel-warning = Tant que le tunnel est ouvert, cet appareil est joignable depuis Internet. Quiconque connaît l’adresse peut demander un accès ; rien n’est accordé sans ton approbation dans cette application. Seul le point d’accès des assistants IA est exposé, jamais l’application elle-même.
ui-ai-tunnel-open = Ouvrir le tunnel
ui-ai-tunnel-close = Fermer le tunnel
ui-ai-tunnel-on = Cet appareil est joignable depuis Internet. L’accès doit toujours être approuvé dans cette application.
ui-ai-tunnel-starting = Ouverture du tunnel…
ui-ai-tunnel-retrying = cloudflared s’est arrêté. Nouvel essai…
ui-ai-tunnel-address = Adresse à donner à un assistant ailleurs
ui-ai-tunnel-changes = Cette adresse est temporaire : elle change à chaque démarrage du tunnel, et il faut alors donner la nouvelle à l’assistant.
ui-ai-tunnel-session = Le tunnel se ferme quand tu le fermes ou que tu quittes l’application. Il ne démarre jamais tout seul.
ui-local-backup = Personne d’autre n’en a de copie : sauvegarde toi-même le dossier des notes.
ui-local-later = Tu pourras ajouter plus tard un espace sur un serveur, à côté de celui-ci, et y copier ou y déplacer tes brains.
ui-local-needs-server = Ceci demande un serveur Memex. En mode local, tes notes n’existent que sur cet appareil, sans compte et sans personne à joindre. Tu peux te connecter à un serveur dans « Cet appareil ».
ui-local-profile-hint = Ce nom signe tes modifications dans l’historique de tes notes. Il n’y a pas de compte : ni adresse e-mail ni mot de passe.
ui-local-manage-brains = Gérer les brains
ui-local-delete-hint = En mode local, le dossier n’est pas détruit : il est déplacé dans « .memex-orphaned » dans ton dossier de notes, sans son historique. Supprime-le là pour libérer la place.
ui-device-mode = Mode

# --- Encrypted brains ---
ui-brain-encrypted = Chiffré
ui-brain-locked = Ce brain est chiffré
ui-brain-encrypt-option = Chiffrer ce brain
ui-brain-encrypt-option-hint = Ses notes, leurs noms et son historique sont stockés chiffrés sur le serveur. Seuls ses membres peuvent les lire. Perdre votre mot de passe et votre clé de récupération, c’est perdre le brain.
ui-brain-encrypt-sign-in = Déconnectez-vous puis reconnectez-vous pour créer des brains chiffrés : la clé de votre compte est créée quand vous vous connectez avec votre mot de passe.
ui-brain-encrypt = Chiffrer ce brain
ui-brain-encrypt-resume = Reprendre le chiffrement
ui-brain-encrypt-intro = Tout ce que contient « { $name } » sera stocké chiffré sur le serveur, avec une clé que seuls ses membres détiennent.
ui-brain-encrypt-point-access = Seuls les membres du brain peuvent le lire. Les administrateurs de l’instance, et quiconque détient son disque ou une sauvegarde, ne le peuvent pas.
ui-brain-encrypt-point-history = Les versions passées des notes ne sont pas conservées : l’historique repart des fichiers actuels. La liste des modifications antérieures reste, sans leur contenu.
ui-brain-encrypt-point-ai = Les clients IA connectés à ce brain doivent être déconnectés puis reconnectés.
ui-brain-encrypt-point-password = Si vous oubliez votre mot de passe et perdez votre clé de récupération, personne ne pourra vous rendre le brain.
ui-brain-encrypt-point-final = C’est irréversible : un brain chiffré ne peut pas redevenir clair. Les sauvegardes faites avant aujourd’hui le contiennent encore en clair.
ui-brain-encrypt-understood = J’ai lu ceci et je veux chiffrer le brain
ui-brain-encrypt-working = Chiffrement en cours… Gardez cette page ouverte.
ui-brain-encrypted-done = Le brain est chiffré.
ui-encryption = Brains chiffrés
ui-encryption-hint = Les brains chiffrés s’ouvrent avec une clé créée à partir de votre mot de passe quand vous vous connectez. La clé de récupération les ouvre si vous réinitialisez un jour votre mot de passe.
ui-encryption-session = Cette session
ui-encryption-unlocked = Ouvre vos brains chiffrés
ui-encryption-locked = Ne peut pas ouvrir les brains chiffrés : déconnectez-vous puis reconnectez-vous avec votre mot de passe
ui-encryption-brains = Brains chiffrés que vous pouvez ouvrir
ui-recovery-key = Clé de récupération
ui-recovery-key-saved = Enregistrée
ui-recovery-key-missing = Pas encore enregistrée
ui-recovery-key-new = Créer une nouvelle clé de récupération
ui-recovery-title = Votre clé de récupération
ui-recovery-intro = Votre clé de récupération est le seul moyen de garder vos brains chiffrés si vous oubliez votre mot de passe. Saisissez votre mot de passe pour la voir.
ui-recovery-show = Afficher ma clé de récupération
ui-recovery-warning = Notez cette clé ou rangez-la dans un gestionnaire de mots de passe. Elle n’est affichée qu’une fois et remplace toute clé précédente. Sans elle, une réinitialisation du mot de passe vous fait perdre définitivement vos brains chiffrés.
ui-recovery-saved = J’ai enregistré ma clé de récupération en lieu sûr
ui-recovery-done = Votre clé de récupération est enregistrée.
ui-reset-encrypted-warning = Ce compte a { $n } brain(s) chiffré(s). Leur clé est protégée par votre mot de passe : pour les garder, saisissez votre clé de récupération. Sans elle, ils sont définitivement perdus pour ce compte ; un autre membre qui détient encore la clé peut les partager à nouveau avec vous.
ui-reset-recovery-hint = La clé que vous avez enregistrée en créant votre premier brain chiffré.
ui-reset-forfeit = Je n’ai pas ma clé de récupération et j’accepte de perdre l’accès à mes brains chiffrés
ui-admin-brain-encryption = Brains chiffrés
ui-admin-brain-encryption-off = Non proposés
ui-admin-brain-encryption-optional = Proposés à la création d’un brain
ui-admin-brain-encryption-default = Proposés et cochés par défaut
ui-admin-brain-encryption-hint = Un brain chiffré ne peut être lu que par ses membres : ni par les administrateurs, ni depuis le disque ou une sauvegarde. Qui perd à la fois son mot de passe et sa clé de récupération perd ses brains chiffrés.

ui-device-disconnect-keeps = L’espace reste dans l’application, avec ses notes sur cet appareil : seul le même compte peut s’y reconnecter. Pour le retirer de cet appareil, retire l’espace.
ui-spaces = Espaces
ui-spaces-hint = Un espace est un compte sur un serveur, ou cet appareil seul. Chacun garde ses brains dans un dossier à lui et se synchronise de son côté.
ui-space-add = Ajouter un espace…
ui-space-add-title = Ajouter un espace
ui-space-add-explain = Un espace est un compte sur un serveur, ou cet appareil seul. Le nouveau s’ajoute à côté de ceux que tu as déjà : ils restent tels quels, et chacun se synchronise de son côté.
ui-space-add-brains = Ses brains vont dans un dossier à lui, dans ton dossier de notes. Rien ne passe d’un espace à l’autre sans que tu le demandes : un brain se copie vers un autre espace depuis la liste des brains.
ui-space-remove = Retirer cet espace…
ui-space-remove-short = Retirer…
ui-space-remove-title = Retirer « { $space } » de cet appareil ?
ui-space-remove-files = Aucune note n’est supprimée. Les dossiers de ses brains sont déplacés, tels quels, dans un dossier nommé « { $space } (removed …) », avec la date, dans ton dossier de notes ({ $folder }). L’application ne touche plus jamais à ce dossier : garde-le, ou supprime-le toi-même.
ui-space-remove-server = L’application se déconnecte du serveur et arrête de synchroniser cet espace. Rien ne change sur le serveur : ajoute de nouveau l’espace et ses brains sont téléchargés de nouveau.
ui-space-remove-local = Cet espace n’existe que sur cet appareil. L’historique des versions de ses brains et les accès donnés aux assistants IA ne sont pas conservés ; les notes, elles, le sont, dans ce dossier.
ui-space-remove-pending = Modifications pas encore envoyées au serveur : { $count }. Elles restent dans les fichiers mis de côté, et nulle part ailleurs.
ui-space-current = Espace : { $space }
ui-space-shown = Affiché
ui-space-open = Afficher
ui-space-status-local = Sur cet appareil uniquement
ui-space-status-signed-out = Déconnecté
ui-space-status-offline = Hors ligne
ui-space-status-error = Erreur de synchronisation
ui-space-status-syncing = Synchronisation…
ui-space-status-synced = À jour
ui-space-again-title = Se reconnecter à { $space }
ui-space-again-explain = Les notes de cet espace sur cet appareil appartiennent à { $account } : seul ce compte peut se reconnecter ici. En attendant, elles ne sont pas synchronisées.
ui-space-again-other = Pour utiliser un autre compte ou un autre serveur, ajoute un espace. Pour retirer celui-ci de l’appareil, retire-le.
ui-switch-to-space = Passer à l’espace « { $space } »
ui-settings-scope-space = Ces réglages sont ceux de l’espace { $space }.
ui-settings-scope-device = Ces réglages sont ceux de cet appareil, quel que soit l’espace.
ui-brain-copy = Copier vers un autre espace…
ui-brain-copy-title = Copier « { $brain } » vers un autre espace
ui-brain-copy-to = Vers l’espace
ui-brain-copy-explain = Un nouveau brain est créé dans cet espace et tous les fichiers de celui-ci y sont copiés. Le brain reste ici, inchangé : ce sont ensuite deux brains distincts.
ui-brain-copy-history = L’historique des versions n’est pas copié : l’historique de la copie commence maintenant. Les personnes avec qui le brain est partagé ne le sont pas non plus, ni les dossiers vides.
ui-brain-copy-checks = L’espace doit pouvoir le recevoir (droit de créer des brains, quotas) : sinon, rien n’est modifié. La copie continue si l’application est fermée entre-temps, et chaque fichier est vérifié avant qu’elle soit dite terminée.
ui-brain-copy-move = Retirer ensuite le brain de cet espace
ui-brain-copy-move-explain = Une fois chaque fichier vérifié dans l’autre espace, ce brain quitte cet espace, avec son historique des versions. Son dossier n’est pas supprimé : il est mis de côté, dans ton dossier de notes.
ui-brain-copy-only = Un brain conservé sur un serveur est seulement copié depuis ici. Une fois la copie vérifiée, supprime toi-même l’original si tu n’en veux plus.
ui-brain-copy-no-space = Il n’y a pas d’autre espace vers lequel copier. Ajoute d’abord un espace.
ui-brain-copy-submit = Copier
ui-brain-copy-submit-move = Déplacer
ui-move-copying = Copie de « { $brain } » vers { $space }…
ui-move-uploading = Envoi de « { $brain } » vers { $space }…
ui-move-done = « { $brain } » a été copié vers { $space }.
ui-move-done-moved = « { $brain } » a été déplacé vers { $space }.
ui-move-done-hint = Chaque fichier a été vérifié.
ui-move-failed = « { $brain } » n’a pas pu être copié vers { $space }.

# --- Oubli doux ---
ui-archive = Archiver
ui-archived = Archivée
ui-restore = Rétablir
ui-restore-note = Sortir des archives
ui-archived-show = Afficher les notes archivées
ui-archived-hide = Masquer les notes archivées
ui-note-archived = Cette note est archivée. Elle reste ici, mais la recherche et le graphe ne la montrent plus.
ui-toast-archived = { $n ->
    [one] Note archivée. Rien n’a été supprimé.
   *[other] { $n } notes archivées. Rien n’a été supprimé.
}
ui-toast-restored = { $n ->
    [one] Note rétablie.
   *[other] { $n } notes rétablies.
}
ui-supersede = Remplacée par…
ui-supersede-title = Quelle note remplace « { $name } » ?
ui-supersede-hint = L’ancienne note reste ici. La recherche ne la montre plus, et la personne qui l’ouvre est renvoyée vers la nouvelle.
ui-supersede-none = Aucune autre note.
ui-supersede-confirm = Marquer comme remplacée
ui-toast-superseded = Marquée comme remplacée.
ui-superseded-by = Cette note a été remplacée par
ui-superseded-by-missing = Cette note a été remplacée par « { $name } », qui n’est pas ici.
ui-filter-notes = Filtrer les notes
ui-archived-passage = Passage archivé
ui-archive-selection = Archiver les lignes sélectionnées, ou les rétablir (sur un titre : toute sa section)
ui-passage-archived = Passage archivé. Il reste dans la note.
ui-passage-restored = Passage rétabli.
ui-search-include-archived = Inclure les notes et passages archivés
ui-search-in-folder = Rechercher dans ce dossier
ui-search-folder-idle = Recherche plein texte dans le dossier « { $folder } ».
ui-search-folder-chip = Recherche limitée au dossier « { $folder } »
ui-search-folder-clear = Rechercher dans tout le brain
ui-graph-include-archived = Notes archivées
ui-graph-include-archived-hint = Afficher aussi les notes archivées et leurs liens
ui-to-sort = À trier
ui-to-sort-hint = Les notes que personne n’a modifiées ni ouvertes depuis { $days } jours. Archive ce qui n’est plus d’actualité : rien n’est supprimé, et rien n’est archivé à ta place.
ui-to-sort-hint-encrypted = Les notes que personne n’a modifiées depuis { $days } jours. Ce brain est chiffré : Memex n’enregistre pas quelles notes sont ouvertes. Archive ce qui n’est plus d’actualité : rien n’est supprimé.
ui-to-sort-none = Rien à trier.
ui-to-sort-pick = Sélectionner « { $name } »
ui-to-sort-modified = modifiée { $when }
ui-to-sort-read = ouverte { $when } ({ $n }×)
ui-to-sort-never-read = aucune ouverture enregistrée
ui-to-sort-count = { $n ->
    [one] 1 note
   *[other] { $n } notes
} · { $picked } sélectionnée(s)
ui-to-sort-more = { $n ->
    [one] Et 1 de plus.
   *[other] Et { $n } de plus.
}
ui-select-all = Tout sélectionner
ui-archive-selected = Archiver la sélection ({ $n })
ui-pin = Épingler
ui-unpin = Désépingler
ui-pinned = Épinglée
ui-pinned-hint = Épinglée : jamais proposée au tri, et pas archivée tant que personne ne la désépingle.
ui-toast-pinned = Note épinglée. Elle ne sera ni proposée au tri ni archivée.
ui-toast-unpinned = Note désépinglée.
ui-via-api = clé d’API
ui-login-link-ready = Continue pour te connecter.
ui-login-link-continue = Continuer
ui-api-keys = Clés d’API
ui-api-keys-explain = Une clé permet à un programme d’utiliser l’API de Memex en ton nom, dans la limite des actions et des dossiers que tu choisis. Elle ne peut jamais faire plus que toi, et cesse de fonctionner dès que tu la révoques.
ui-api-keys-none = Aucune clé d’API pour l’instant.
ui-api-key-new = Nouvelle clé d’API
ui-api-key-name = Nom
ui-api-key-scopes = Ce que la clé peut faire
ui-api-key-folders = Dossiers
ui-api-key-folders-hint = Là où la clé peut lire ou écrire des notes. Laisse le dossier vide pour un brain entier. Une clé n’ouvre pas les brains chiffrés.
ui-api-key-folder-placeholder = Dossier (vide : brain entier)
ui-api-key-add-folder = Ajouter le dossier
ui-api-key-create = Créer la clé
ui-api-key-made = Copie cette clé maintenant : elle ne sera plus affichée.
ui-api-key-revoke-confirm = Révoquer la clé « { $name } » ? Les programmes qui l’utilisent cessent de fonctionner aussitôt.
ui-api-key-revoked = Clé révoquée
ui-scope-notes-read = lire les notes des dossiers ci-dessous
ui-scope-notes-write = lire et écrire les notes des dossiers ci-dessous
ui-scope-invitations-create = inviter des personnes
ui-scope-login-links-create = connecter les personnes qu’elle a invitées (administrateurs seulement)
ui-scope-webhooks-manage = gérer les webhooks
ui-scope-other = autre
ui-not-in-frame = Cette page ne peut pas être utilisée à l’intérieur d’un autre site.
ui-not-in-frame-open = Ouvrir Memex

# --- Import de notes existantes ---
ui-import = Importer des notes…
ui-import-here = Importer ici…
ui-import-title = Importer des notes existantes
ui-import-intro = Récupère un coffre Obsidian, un dossier de fichiers Markdown ou un export Notion. L’original est seulement lu : rien n’y est modifié ni déplacé.
ui-import-to = Importer dans
ui-import-to-new = Un nouveau brain, au nom du dossier ou de l’archive
ui-import-to-here = « { $folder } », dans un nouveau dossier au nom de la source
ui-import-choose-folder = Choisir un dossier…
ui-import-choose-zip = Choisir un fichier .zip…
ui-import-drop = Tu peux aussi déposer un fichier .zip ici.
ui-import-path = Dossier sur cet ordinateur
ui-import-path-hint = Le chemin complet d’un dossier, ou d’un fichier .zip.
ui-import-selected-folder = { $n ->
        [one] « { $name } » : { $n } fichier
       *[other] « { $name } » : { $n } fichiers
    }
ui-import-selected-zip = « { $name } » ({ $size } Mo)
ui-import-limits = Au plus 50 000 fichiers et 2 Go en tout, 50 Mo par fichier. Les fichiers et dossiers cachés (.obsidian, .git, .trash…) sont laissés de côté, et rien de ce qui existe déjà n’est remplacé.
ui-import-start = Importer
ui-import-sending = Envoi des fichiers : { $done } sur { $total }
ui-import-sending-zip = Envoi de l’archive…
ui-import-writing = Import en cours : { $done } sur { $total }
ui-import-preparing = Lecture de la source…
ui-import-keep-open = Garde cette fenêtre ouverte jusqu’à la fin de l’import.
ui-import-done = { $n ->
        [one] { $n } fichier importé dans « { $brain } ».
       *[other] { $n } fichiers importés dans « { $brain } ».
    }
ui-import-failed = L’import s’est arrêté : { $reason }
ui-import-partial = Ce qui a été importé avant reste dans le brain.
ui-import-renamed = { $n ->
        [one] { $n } fichier importé sous un autre nom
       *[other] { $n } fichiers importés sous un autre nom
    }
ui-import-renamed-why = Un nom ne peut pas contenir : ? * " < > | ni finir par un point : ces caractères sont devenus « - », et deux fichiers n’ont jamais le même nom.
ui-import-skipped = { $n ->
        [one] { $n } fichier laissé de côté
       *[other] { $n } fichiers laissés de côté
    }
ui-import-links-rewritten = { $n ->
        [one] { $n } lien pointe maintenant vers le nouveau nom de sa note.
       *[other] { $n } liens pointent maintenant vers le nouveau nom de leur note.
    }
ui-import-links-left = { $n ->
        [one] { $n } lien vers une note renommée n’a pas pu être réécrit avec certitude et a été laissé tel quel, dans :
       *[other] { $n } liens vers des notes renommées n’ont pas pu être réécrits avec certitude et ont été laissés tels quels, dans :
    }
ui-import-notion = C’est un export Notion : les identifiants à la fin des noms ont été retirés, et les liens suivent.
ui-import-truncated = Seuls les premiers éléments de chaque liste sont affichés.
ui-import-open = Ouvrir
ui-import-reason-hidden = fichiers et dossiers cachés
ui-import-reason-system = fichiers du système ou d’un éditeur
ui-import-reason-unsafe-path = un chemin qui sort du dossier importé
ui-import-reason-symlink = un lien symbolique
ui-import-reason-encrypted = protégé par un mot de passe
ui-import-reason-too-large = plus de 50 Mo
ui-import-reason-invalid-name = aucun nom valide n’a pu être formé
ui-import-reason-exists = ce nom est déjà pris dans le brain
ui-import-reason-identical = déjà dans le brain, à l’identique
ui-import-reason-forbidden = tu ne peux pas écrire là
ui-import-reason-unreadable = n’a pas pu être lu
ui-import-reason-not-received = n’a pas été envoyé
ui-import-reason-other = laissé de côté
