# Proposition d’amendement à ADR 0020

**Statut proposé.** La distribution publique suit [ADR 0020](0020-omp-standard-plugin.md) pendant la qualification du profil natif privé.

Le catalogue unique contient les exécutables issus du verrou natif. OMP charge l’extension Semctx depuis son cache, puis l’extension choisit la cible d’après le système et l’architecture. Elle vérifie les empreintes du CLI, du serveur et du skill avant de les enregistrer via `@oh-my-pi/pi-coding-agent/capability`. Un échec de mesure bloque l’enregistrement et produit un diagnostic. OMP utilise son runtime intégré et les exécutables du cache.

Ce profil privé remplace le manifeste MCP statique et le shim du skill par les deux fournisseurs. L’identité de serveur et le transport stdio restent ceux du plugin. La CLI provient du skill sélectionné et garde le répertoire et les arguments d’appel. La garde commune ADR 0007/0029 conserve ses décisions, ses refus et son affichage. Le paquet privé peut proposer son CLI cache vérifié par empreinte et version pour la récupération. Le code de qualification ne choisit aucun exécutable depuis le répertoire de dépôt. Le cache doit rester immuable entre qualification et exécution de la commande affichée.

Le témoin porte sur OMP 18.1.11 en mode RPC et installation de projet. Le cycle passe avec le même verrou sur les runners Linux GNU x64 et ARM64 et macOS x64 et ARM64. Le registre est global au processus. Deux sessions successives conservent une instance MCP et le même catalogue de 26 outils. Le témoin redémarre OMP après la mise à jour simulée et la désinstallation. [Qualification du verrou de `0c12917e`](https://github.com/hoklims/semctx/actions/runs/47108310943)

Sur macOS ARM64, le même témoin passe localement en mode `rpc-ui`. En ACP avec une liste client de serveurs vide, les plugins Bun et natif exposent les mêmes onze outils hôtes et ne lancent aucun serveur MCP. Windows, le terminal interactif, le SDK direct, ACP avec serveur fourni, le rechargement à chaud et la coexistence de sessions indépendantes restent à qualifier.

Avant activation, reproduire le confinement, la gestion des données locales et les réglages hôte du manifeste Agent Plugins. Qualifier la parité MCP et guard par cible à partir du catalogue candidat. Le workflow de qualification doit produire l’archive source et les binaires du même commit, puis transmettre au générateur le SHA de ce commit et l’empreinte du verrou du même run. Le générateur compare ces coordonnées aux fichiers reçus. La provenance des binaires dépend des reçus du workflow producteur.
