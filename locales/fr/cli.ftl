## Outils en ligne de commande : installeur, assistant et commandes de maintenance.

cli-error = Erreur :
cli-warning = Attention :
cli-canceled = Annulé. Rien n'a été modifié.

## Questions

cli-prompt-yes = o
cli-prompt-no = n
cli-prompt-yes-no-error = Réponds par o (oui) ou n (non).
cli-prompt-select-help = Flèches haut/bas pour te déplacer, Entrée pour choisir, Échap pour annuler

## Menu principal

cli-menu-welcome = Memex { $version } - assistant d'installation
cli-menu-title = Que veux-tu faire ?
cli-menu-install = Installer Memex sur cette machine
cli-menu-update = Mettre à jour Memex
cli-menu-status = Afficher l'état
cli-menu-backup = Sauvegarder
cli-menu-restore = Restaurer une sauvegarde
cli-menu-reset = Réinitialiser (mot de passe perdu, ou tout effacer)
cli-menu-uninstall = Désinstaller
cli-menu-quit = Quitter

## Installation : questions

cli-install-ask-mode = Comment accédera-t-on à cette instance ?
cli-install-mode-ip = Avec l'adresse IP et un port (HTTP simple, le plus facile)
cli-install-mode-domain = Avec un nom de domaine (HTTPS)
cli-install-mode-tunnel = Par un tunnel (aucun port à ouvrir, fonctionne derrière une box)
cli-install-ask-port = Port du serveur Memex (par défaut { $port })
cli-install-ask-address = Adresse que les gens taperont pour joindre cette machine
cli-install-ask-domain = Nom de domaine (par exemple brain.example.com)
cli-install-found-nginx = nginx a été détecté : Memex sera placé derrière lui.
cli-install-found-apache = Apache a été détecté : Memex sera placé derrière lui.
cli-install-found-other = Les ports 80/443 sont utilisés par { $program } : Memex écoutera en local et tu dirigeras { $program } vers lui.
cli-install-found-nothing = Aucun serveur web détecté sur les ports 80/443 : Memex servira lui-même le domaine.
cli-install-ask-https = Configurer HTTPS automatiquement avec un certificat Let's Encrypt gratuit ?
cli-install-ask-email = Adresse e-mail pour les avis d'expiration du certificat (facultatif, Entrée pour passer)
cli-install-dns-record = Avant de pouvoir obtenir le certificat, le domaine doit mener à cette machine. Chez le fournisseur DNS de ton domaine, crée cet enregistrement : { $domain }  { $type }  { $address }
cli-install-dns-this-machine = l'adresse IP publique de cette machine
cli-install-dns-ok = { $domain } mène bien à cette machine.
cli-install-dns-unresolved = { $domain } n'a pas encore d'enregistrement DNS (un nouvel enregistrement peut mettre quelques minutes à être visible).
cli-install-dns-elsewhere = { $domain } mène à { $found }, qui n'est pas l'adresse vue sur cette machine. C'est normal derrière un répartiteur de charge ou une traduction d'adresses ; sinon l'enregistrement est faux ou pas encore à jour.
cli-install-dns-ask = Et maintenant ?
cli-install-dns-retry = Vérifier à nouveau
cli-install-dns-continue = Continuer quand même et demander le certificat
cli-install-dns-skip-https = Continuer sans HTTPS pour l'instant
cli-install-tunnel-explain = Un tunnel rend Memex accessible depuis Internet sans ouvrir de port. Il utilise cloudflared (de Cloudflare), qui sera téléchargé.
cli-install-ask-tunnel = Quel type de tunnel ?
cli-install-tunnel-quick = Rapide : aucun compte nécessaire, mais l'adresse change à chaque redémarrage
cli-install-tunnel-named = Permanent : adresse stable sur ton propre domaine (compte Cloudflare gratuit nécessaire)
cli-install-named-explain = Dans le tableau de bord Cloudflare (Zero Trust > Networks > Tunnels), crée un tunnel, copie son jeton et ajoute un nom d'hôte public.
cli-install-ask-token = Jeton du tunnel
cli-install-ask-hostname = Nom d'hôte public du tunnel (par exemple brain.example.com)
cli-install-ask-overwrite = { $path } existe déjà et est différent. Le remplacer ? (une copie est gardée dans { $path }.memex.bak)
cli-install-plan-title = Voici ce qui va être fait :
cli-install-ask-proceed = Continuer ?
cli-install-applying = Installation en cours...

## Installation : notes, avertissements, erreurs

cli-note-plain-http = HTTP simple : les mots de passe et les notes circulent en clair. Convenable sur un réseau de confiance ; sinon, utilise un domaine ou un tunnel.
cli-note-https-manual = HTTPS n'a pas été configuré car certbot n'est pas installé. Pour l'ajouter : installe certbot avec son greffon { $plugin }, lance `certbot --{ $plugin } -d { $domain }`, puis mets public_url à https://{ $domain } dans { $config } et lance `systemctl restart memex`.
cli-note-selinux = Si SELinux est actif, autorise Apache à joindre Memex : `setsebool -P httpd_can_network_connect 1`.
cli-note-other-proxy = Les ports 80/443 sont utilisés par { $program }. Configure-le pour rediriger ton domaine vers { $target } (avec les WebSocket, et sans mise en tampon sur /mcp et /api/v1/events).
cli-note-acme = Memex demandera un certificat pour { $domain } à son démarrage : le domaine doit déjà pointer vers cette machine, et les ports 80 et 443 doivent être joignables depuis Internet.
cli-note-quick-tunnel = Tunnel rapide : l'adresse publique change à chaque redémarrage de Memex. Il faut alors mettre à jour les clients IA connectés (MCP) et les liens partagés. Pour un usage durable, choisis un tunnel permanent ou un domaine.
cli-note-named-tunnel = Dans le tableau de bord Cloudflare, le nom d'hôte public { $hostname } du tunnel doit pointer vers le service { $target }.
cli-note-no-systemd = systemd est introuvable sur cette machine : aucun service n'a été installé. Démarre le serveur avec la commande indiquée plus bas.
cli-warn-file-kept = { $path } a été conservé tel quel ; la version de Memex n'a pas été écrite.
cli-warn-command-failed = `{ $command }` a échoué : { $detail }
cli-warn-https-failed = HTTPS n'a pas pu être configuré (`{ $command }` a échoué : { $detail }). L'instance est accessible en HTTP pour l'instant ; corrige le problème et relance la commande, puis mets public_url en https:// dans la configuration.
cli-warn-tunnel-url-unknown = Le tunnel n'a pas annoncé son adresse à temps. Lance `memex status` dans un instant pour la voir.
cli-error-command-failed = `{ $command }` a échoué : { $detail }
cli-error-proxy-site-rejected = Le serveur web a refusé le site Memex (`{ $command }`) : { $detail } - Le site a été retiré et la configuration du serveur web est revenue à son état précédent. Rien d'autre n'y a été modifié.
cli-error-proxy-config-invalid = La configuration actuelle de { $program } est déjà invalide (`{ $command }` échoue avant que Memex ne modifie quoi que ce soit) : { $detail } - Corrige-la, puis relance l'installation. Rien n'a été modifié.
cli-error-need-root = Il faut les droits d'administration : relance avec sudo (ou utilise --no-systemd pour configurer sans service système).
cli-error-port-invalid = Ce n'est pas un port valide (1 à 65535).
cli-error-port-needs-root = Le port { $port } ne peut être utilisé qu'avec les droits d'administration : lance avec sudo ou choisis un port au-dessus de 1024.
cli-error-domain-invalid = « { $domain } » n'est pas un nom de domaine valide (attendu : quelque chose comme brain.example.com).
cli-error-proxy-missing = { $proxy } a été demandé mais n'est pas installé sur cette machine.
cli-error-ports-busy = Les ports 80/443 sont déjà utilisés par { $program } : Memex ne peut pas servir lui-même le domaine. Choisis un autre --proxy ou arrête ce programme.
cli-error-token-missing = Un tunnel permanent a besoin de son jeton (--tunnel-token), à copier depuis le tableau de bord Cloudflare.
cli-error-arch-unsupported = cloudflared n'est pas disponible pour ce processeur ({ $arch }). Installe-le toi-même, ou choisis un autre mode d'accès.
cli-error-mode-required = Pas de terminal pour poser les questions : indique --mode (ip, domain, tunnel-quick ou tunnel-named). Voir `memex install --help`.
cli-error-need-yes = Pas de terminal pour demander confirmation : ajoute --yes.
cli-error-need-confirm-word = Cette action supprime des données. Sans terminal, confirme avec --confirm { $word }.
cli-error-not-interactive = L'assistant a besoin d'un terminal. Utilise plutôt les sous-commandes (voir `memex --help`).
cli-error-no-data = Aucune donnée Memex trouvée dans { $path }. Memex est-il installé ? (essaie `memex install`, ou indique --config)
cli-error-config-unreadable = Impossible de lire { $path } : lance cette commande avec sudo.

## Installation : résumé

cli-summary-title = Memex est installé.
cli-summary-url = Adresse : { $url }
cli-summary-url-pending = Adresse : pas encore connue - lance `memex status` dans un instant.
cli-summary-quick-warning = Cette adresse change à chaque redémarrage de Memex ; `memex status` affiche toujours l'adresse actuelle.
cli-summary-key = Clé d'administration (usage unique) : { $key }
cli-summary-link-intro = Ouvre ce lien pour créer le compte administrateur :
cli-summary-link-later = Quand tu connaîtras l'adresse, ouvre <adresse>/setup et colle la clé.
cli-summary-already-setup = Cette instance a déjà des comptes : aucune clé d'administration n'a été générée. Accès perdu ? Lance `memex reset`.
cli-summary-app = Tout le reste se configure dans l'application.
cli-summary-healthy = Le serveur est en marche.
cli-summary-unhealthy = Le serveur ne répond pas encore à { $url }. Vérifie avec `memex status` et `journalctl -u memex`.
cli-summary-not-started = Le service est activé mais n'a pas été démarré (`systemctl start memex`).
cli-summary-run-manually = Démarre le serveur avec :
cli-summary-no-user = Aucun service système ni utilisateur système dédié n'a été créé : le serveur tourne sous le compte de la personne qui le démarre.

## État

cli-status-version = Memex { $version }
cli-status-service-active = Service : en marche
cli-status-service-stopped = Service : arrêté (`systemctl start memex`)
cli-status-service-none = Service : non installé comme service système
cli-status-config = Configuration : { $path }
cli-status-config-missing = Configuration : { $path } (introuvable, valeurs par défaut utilisées)
cli-status-access-quick = Accès : tunnel rapide, écoute sur { $listen }
cli-status-access-named = Accès : tunnel permanent, écoute sur { $listen }
cli-status-access-acme = Accès : direct avec HTTPS intégré, écoute sur { $listen }
cli-status-access-proxy = Accès : derrière un proxy inverse, écoute sur { $listen }
cli-status-access-direct = Accès : direct, écoute sur { $listen }
cli-status-url = Adresse : { $url }
cli-status-url-changes = (tunnel rapide : cette adresse change à chaque redémarrage de Memex)
cli-status-data = Données : { $path } ({ $size })
cli-status-counts = Utilisateurs : { $users }, brains : { $brains }
cli-status-schema = Schéma de la base : version { $version }
cli-status-no-data = Pas encore de données dans { $path }.
cli-status-update-mode = Mises à jour : { $mode }
cli-status-update-available = La version { $version } est disponible : lance `memex update`.
cli-status-update-current = Memex est à jour.
cli-status-update-unknown = Aucune vérification de mise à jour n'a encore été faite.
cli-status-semantic-on = Recherche sémantique : activée (modèle { $model }, { $notes } notes indexées)
cli-status-semantic-off = Recherche sémantique : désactivée
cli-status-semantic-no-model = Recherche sémantique : activée, mais le modèle n'est pas installé (lance `memex model install`)
cli-status-health-ok = Santé : le serveur répond à { $url }
cli-status-health-down = Santé : pas de réponse à { $url }

## Sauvegarde et restauration

cli-backup-done = Sauvegarde écrite dans { $path } ({ $size }, { $files } fichiers).
cli-backup-hint = Copie-la sur une autre machine : une sauvegarde qui reste sur le même disque ne protège pas contre la perte de ce disque.
cli-restore-ask-file = Fichier de sauvegarde à restaurer
cli-restore-info = Cette sauvegarde a été faite par Memex { $version } le { $date } et contient { $files } fichiers.
cli-restore-ask = Remplacer les données de { $path } par cette sauvegarde ? (les données actuelles sont mises de côté, pas supprimées)
cli-restore-done = La sauvegarde a été restaurée.
cli-restore-previous = Les données qui étaient là avant se trouvent dans { $path }. Supprime-les quand tu auras tout vérifié.
cli-restore-config-kept = La configuration actuelle a été conservée ; celle de la sauvegarde a été enregistrée dans { $path }.
cli-restore-start-hint = Démarre le serveur pour utiliser les données restaurées.
cli-reindex-brain = Brain { $brain } : { $indexed } notes indexées.
cli-reindex-report = Brain { $brain } : { $added } ajoutés, { $modified } modifiés, { $removed } supprimés sur le disque ; { $indexed } notes indexées.
cli-reindex-done = Terminé.

## Réinitialisation et clé d'administration

cli-admin-key-exists = Cette instance a déjà des comptes : la clé d'installation n'est plus acceptée. Si tu as perdu l'accès, lance `memex reset`.
cli-reset-ask = De quoi as-tu besoin ?
cli-reset-option-link = Un lien pour choisir un nouveau mot de passe administrateur
cli-reset-option-erase = Tout effacer et repartir de zéro
cli-reset-ask-admin = Quel administrateur ?
cli-reset-link = Lien de mot de passe pour { $name } ({ $email }), utilisable une seule fois :
cli-error-reset-choice = Indique --password-link ou --erase (voir `memex reset --help`).
cli-error-no-admin = Cette instance n'a aucun administrateur actif. Restaure une sauvegarde, ou efface tout et recommence.
cli-error-no-such-admin = Aucun administrateur actif n'a l'adresse { $email }.
cli-error-several-admins = Il existe plusieurs administrateurs : indique --email avec l'une de ces adresses : { $emails }.
cli-erase-warning = Cette action supprime définitivement tous les brains, comptes et réglages de { $path }.
cli-erase-ask = Vraiment tout effacer ?
cli-erase-type-word = Tape { $word } (ou l'adresse de l'instance, { $url }) pour confirmer
cli-erase-done = Tout a été effacé. L'instance est prête à être configurée de nouveau.
cli-erase-backup = Une sauvegarde a été faite avant : { $path }

## Désinstallation

cli-uninstall-ask = Retirer Memex de cette machine ? (service, programme et configuration du serveur web créée par l'installeur)
cli-uninstall-ask-data = Supprimer aussi toutes les données de { $path } ? C'est irréversible.
cli-uninstall-done = Memex a été désinstallé.
cli-uninstall-no-manifest = Aucun enregistrement d'installation trouvé : seuls les fichiers par défaut du service et du programme ont été retirés.
cli-uninstall-kept = Tes données ont été conservées dans { $path } et la configuration dans { $config }. Supprime-les toi-même si tu n'en as plus besoin.

## Mise à jour

cli-update-current = Version installée : { $version }
cli-update-none = Memex est à jour.
cli-update-available = La version { $version } est disponible.
cli-update-notes = Notes de version : { $url }
cli-update-ask = Installer la version { $version } maintenant ? (le serveur redémarre ; une sauvegarde est faite avant)
cli-update-installing = Téléchargement, vérification de la signature et installation...
cli-update-done = La version { $version } est installée.
cli-update-restarted = Le service a été redémarré.
cli-update-restart-hint = Redémarre le serveur pour utiliser la nouvelle version.
cli-update-ask-rollback = Revenir à la version installée avant la dernière mise à jour ?
cli-update-rolled-back = Le programme précédent a été remis en place (version { $version }).
cli-update-rollback-db = Si la version plus récente avait déjà mis à niveau la base de données, restaure aussi la sauvegarde automatique qui se trouve dans { $path } (pre-update-*.tar.gz) avec `memex restore`.
cli-update-mode-set = Mode de mise à jour réglé sur { $mode }.
cli-error-update-check = Impossible de vérifier les mises à jour

## memex model

cli-model-status-enabled = Recherche sémantique : activée
cli-model-status-disabled = Recherche sémantique : désactivée
cli-model-status-model = Modèle : { $name } ({ $dimensions } dimensions, { $size }, licence { $license })
cli-model-status-installed = Fichiers du modèle : installés dans { $path }
cli-model-status-missing = Fichiers du modèle : non installés (lance `memex model install`)
cli-model-status-index = Index : { $notes } notes, { $chunks } passages
cli-model-install-downloading = Téléchargement de { $name } ({ $size })…
cli-model-install-progress = { $percent } %
cli-model-install-verifying = Vérification des fichiers du modèle…
cli-model-install-done = Modèle { $id } installé dans { $path }.
cli-model-install-license = Licence : { $license }. { $attribution }
cli-model-install-enabled = La recherche sémantique est activée. Un serveur en marche le remarque en moins d'une minute et indexe les notes en arrière-plan.
cli-model-remove-ask = Supprimer le modèle de recherche sémantique et désactiver la recherche sémantique ?
cli-model-remove-done = Modèle supprimé. La recherche sémantique est désactivée.
cli-model-remove-none = Aucun modèle n'était installé. La recherche sémantique est désactivée.
cli-model-remove-purged = { $chunks } vecteurs enregistrés ont été supprimés.
cli-model-remove-kept = Les vecteurs déjà calculés ont été conservés (`memex model remove --purge` les supprime).
cli-error-model-source = { $path } n'existe pas. Indique un dossier de modèle ou une archive memex-model-*.tar.gz.
cli-error-model-install = Le modèle n'a pas pu être installé : { $error }
