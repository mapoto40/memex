## Notifications : modèles de messages et libellés des réglages de canaux.
## Les paramètres sont documentés sur `memex_notify::render`.

# --- Communs à tous les messages ---
notify-greeting = Bonjour { $recipient },
notify-greeting-anon = Bonjour,
notify-link-hint = Si le bouton ne fonctionne pas, copie ce lien dans ton navigateur :
notify-footer = Ce message a été envoyé automatiquement par { $instance }.

# --- Invitation ---
notify-invitation-subject = Tu es invité·e à rejoindre { $instance }
notify-invitation-body = { $inviter } t'invite à rejoindre { $instance }, un espace partagé de notes Markdown. Ouvre le lien pour créer ton compte.
notify-invitation-body-anon = Tu es invité·e à rejoindre { $instance }, un espace partagé de notes Markdown. Ouvre le lien pour créer ton compte.
notify-invitation-role = Ton rôle : { $role }.
notify-invitation-action = Créer mon compte

# --- Réinitialisation du mot de passe ---
notify-password-reset-subject = Réinitialise ton mot de passe sur { $instance }
notify-password-reset-body = Une réinitialisation du mot de passe a été demandée pour ton compte sur { $instance }. Ouvre le lien pour choisir un nouveau mot de passe. Si tu n'es pas à l'origine de cette demande, ignore ce message : ton mot de passe reste inchangé.
notify-password-reset-action = Choisir un nouveau mot de passe

# --- Confirmation de l'adresse e-mail ---
notify-email-verification-subject = Confirme ton adresse e-mail sur { $instance }
notify-email-verification-body = Ouvre le lien pour confirmer que cette adresse est bien la tienne et l'utiliser pour ton compte sur { $instance }. Le lien fonctionne une seule fois, pendant 24 heures. Si tu n'es pas à l'origine de cette demande, ignore ce message : il ne se passera rien.
notify-email-verification-action = Confirmer mon adresse

# --- Inscription avec une adresse qui a déjà un compte ---
notify-account-exists-subject = Tu as déjà un compte sur { $instance }
notify-account-exists-body = Quelqu'un, sans doute toi, a essayé de créer un compte sur { $instance } avec cette adresse, qui en a déjà un. Rien n'a été modifié. Si tu as oublié ton mot de passe, demande-en un nouveau depuis la page de connexion.
notify-account-exists-action = Se connecter

# --- Dossier partagé avec quelqu'un qui n'a pas encore de compte ---
notify-share-invitation-subject = « { $brain } » a été partagé avec toi sur { $instance }
notify-share-invitation-body = { $actor } a partagé le brain « { $brain } » avec toi sur { $instance }, un espace partagé de notes Markdown.
notify-share-invitation-body-anon = Le brain « { $brain } » a été partagé avec toi sur { $instance }, un espace partagé de notes Markdown.
notify-share-invitation-how = Crée un compte avec cette adresse e-mail pour l'ouvrir : il t'attendra dès que ton adresse sera confirmée.
notify-share-invitation-action = Créer mon compte

# --- Accès accordé ---
notify-access-granted-subject = Tu as maintenant accès à « { $brain } » sur { $instance }
notify-access-granted-body = { $actor } t'a donné accès au brain « { $brain } ».
notify-access-granted-body-anon = Tu as maintenant accès au brain « { $brain } ».
notify-access-granted-path = Élément partagé : { $path }
notify-access-granted-level = Niveau d'accès : { $level }
notify-access-granted-action = Ouvrir dans Memex

# --- Client IA connecté ---
notify-ai-connected-subject = { $client } est maintenant connecté à ton compte sur { $instance }
notify-ai-connected-body = L'application « { $client } » vient d'être connectée à ton compte sur { $instance }. Elle peut lire et modifier tes notes dans la limite des accès que tu as approuvés. Si ce n'est pas toi, révoque son accès sans attendre.
notify-ai-connected-action = Gérer les applications connectées

# --- Mise à jour disponible ---
notify-update-available-subject = Memex { $version } est disponible
notify-update-available-body = Une nouvelle version de Memex est disponible pour { $instance } : { $version }.
notify-update-available-current = Version installée : { $current }
notify-update-available-action = Voir les nouveautés

# --- Message de test ---
notify-test-subject = Message de test de { $instance }
notify-test-body = Ceci est un message de test. Si tu peux le lire, ce canal de notification fonctionne.

## Événements, tels que listés dans les préférences de notification.
notify-event-invitation = Invitation à rejoindre l'instance
notify-event-password-reset = Réinitialisation du mot de passe
notify-event-email-verification = Confirmation d'une adresse e-mail
notify-event-account-exists = Inscription avec une adresse qui a déjà un compte
notify-event-share-invitation = Dossier partagé avec quelqu'un qui n'a pas encore de compte
notify-event-access-granted = Accès à un brain, un dossier ou une note
notify-event-ai-connected = Application IA connectée au compte
notify-event-update-available = Nouvelle version de Memex disponible
notify-event-test = Message de test

## Fournisseurs, tels que listés dans les réglages de canaux.
notify-provider-smtp = E-mail (SMTP)
notify-provider-resend = E-mail (Resend)
notify-provider-telegram = Telegram
notify-provider-twilio-sms = SMS (Twilio)
notify-provider-twilio-whatsapp = WhatsApp (Twilio)
notify-provider-webhook = Webhook (Discord, Slack ou personnalisé)

## Ce qu'un utilisateur doit fournir pour être joint sur un canal.
notify-address-email = Adresse e-mail
notify-address-phone = Numéro de téléphone, au format international
notify-address-telegram = Identifiant de conversation Telegram
notify-address-none = Aucune adresse nécessaire

## Champs de configuration des fournisseurs.
notify-field-host = Serveur
notify-field-port = Port
notify-field-username = Identifiant
notify-field-password = Mot de passe
notify-field-from = Adresse d'expédition
notify-field-encryption = Chiffrement
notify-field-api-key = Clé d'API
notify-field-api-base = URL de l'API (laisser vide pour la valeur par défaut)
notify-field-bot-token = Jeton du bot
notify-field-account-sid = Account SID
notify-field-auth-token = Auth token
notify-field-from-number = Numéro d'expédition
notify-field-url = URL du webhook
notify-field-format = Format
notify-field-secret = Secret de signature
