/*
 * Riftdoor for phone apps: the same core as the command line, for a VpnService on Android or a packet tunnel extension
 * on Apple's systems. DESIGN.md has the reasons. Build it with packaging/phone.sh.
 *
 * Strings are UTF-8. `dir` is a folder of the app's own that holds the account and its keys: keep it out of backups,
 * since two phones with the same keys would keep pushing each other off the network. On Apple's systems it is in the app
 * group, so the app and its extension share it.
 */
#ifndef RIFTDOOR_H
#define RIFTDOOR_H

#ifdef __cplusplus
extern "C" {
#endif

/*
 * Does one thing and gives its answer, to be freed with riftdoor_free. `command` is one of
 *
 *   {"do": "sign_in", "new": true, "email": "...", "password": "...", "name": "What to call this phone"}
 *       Makes an account; without "new" it adds this phone to one. "server" is one's own server's address, if any, and
 *       "code" the two-factor code, or for a new account the one from the mail. The answer is the phone's name as others
 *       will see it, except that a second phone of the same name gets a number, which "status" has once the tunnel is
 *       up. Takes 64 MB for a moment, which an extension on iOS doesn't have: call it from the app.
 *   {"do": "status"}
 *       {"email": ..., "server": ..., "name": what this phone was last named, "exit": the device that was chosen as the
 *       exit, null for none and "" if it is no longer there, "status": {"connected": true, "signed_out": whether
 *       the server no longer knows this phone, "name": ..., "ip": ..., "note": "",
 *       "devices": [{"id", "name", "ip", "online", "exit", "using_exit", "path", "sent", "received"}, ...],
 *       "exit_problem": why no traffic goes through the exit that was chosen, "network": the same on every device or the
 *       server is lying (one that was off when a device was removed or the password changed has the old one until it's
 *       connected), "strangers": [ids of devices that aren't part of this network]}}, with "email" null while
 *       signed out and "status" null before the first start. Only reads files, and is current to about 3 seconds while
 *       traffic flows. If the system killed the tunnel it still says "connected", so ask the system whether it runs.
 *       What is in "status" is from when it last did: only the outer "name" and "exit" are the choices as they are now.
 *       Both files are replaced as they change, so an app can watch the folder instead of asking.
 *   {"do": "exit", "name": "nas"}     sends all internet traffic through that device; null for none
 *   {"do": "name", "name": "phone"}   renames this phone
 *   {"do": "log_out"}                 removes this phone from the account, and the account from this phone even if the
 *       server can't be reached. Then the answer is why it didn't confirm: remove the phone from another device too.
 *   {"do": "delete_account", "password": "...", "code": "..."}      takes 64 MB too
 *
 * and the answer {"ok": ...}, or {"error": "for people", "code": "need_code"}, with "code" one of
 *
 *   need_code    ask for the two-factor code and call again with it
 *   confirm      a new account's address got a mail with a code: ask for that and call again with it. The same answer
 *                to a code means it was wrong or is too old, and a call without one sends another mail
 *   denied       wrong email, password or code
 *   signed_out   this phone isn't signed in, or was removed from the account
 *   other
 *
 * It may take as long as the network does, so call it from a background thread. After exit and name, tell the running
 * tunnel with riftdoor_changed. After log_out and delete_account, stop it.
 */
char *riftdoor_call(const char *dir, const char *command);
void riftdoor_free(char *answer);

typedef struct riftdoor riftdoor;

/*
 * Runs the tunnel on a thread of its own until riftdoor_stop, and returns at once. NULL if there's no thread to be had.
 *
 * `configure` is called once the phone's address is known, and again whenever something changes. It sets the system's
 * tunnel up, replacing what was there, and returns its file descriptor, which Riftdoor closes: a detached one from
 * Android's establish(), a dup() of the utun's on Apple's. Return -1 if the system refused, which ends the tunnel. Wait
 * in it until the system is done, but not forever: setTunnelNetworkSettings sometimes never calls back, so go on after 5
 * seconds as if it had. The settings are
 *
 *   {"addresses": ["10.213.0.7/32"], "routes": ["10.213.0.0/16"], "dns": ["10.213.255.254", "10.213.255.253"],
 *    "match_domains": ["rift"], "mtu": 1280}
 *
 * An IP version with no route here stays outside the tunnel; Android takes allowFamily() for that. "match_domains" is
 * for Apple's NEDNSSettings. Android has no such thing and sends every lookup to "dns", so it has to pass the network's
 * own resolvers to riftdoor_moved. The tunnel's own connections must stay outside it: they do in Apple's extensions,
 * and on Android after addDisallowedApplication() with the app's own package.
 *
 * `stopped` is called if the tunnel ends by itself, with why: this phone was removed from the account, say. The handle
 * still has to go to riftdoor_stop. With an exit chosen a removed phone keeps its tunnel, since its traffic would go out
 * in the open without it. "exit_problem" and "note" say so, and it ends once the exit is turned off.
 *
 * Both get `context`, and a string that is only there until they return, so copy what is needed later. They are called
 * on Riftdoor's thread. In JNI, attach it to the virtual machine for the length of the call. Neither may call
 * riftdoor_stop, nor wait for a thread that might be in it, such as the main one.
 */
riftdoor *riftdoor_start(const char *dir, int (*configure)(void *context, const char *settings),
                         void (*stopped)(void *context, const char *why), void *context);

/* A command has changed something. Riftdoor doesn't look by itself, to let the phone sleep. */
void riftdoor_changed(const riftdoor *);

/*
 * The phone is on another network, or was asleep. Call it whenever the system says so, and on Android right after
 * riftdoor_start too. `resolvers`: the addresses of the network's own DNS resolvers, with spaces between them, as
 * Android's getHostAddress() writes them, or NULL where "match_domains" keeps other lookups away.
 */
void riftdoor_moved(const riftdoor *, const char *resolvers);

/*
 * Ends the tunnel, waits until it has, and frees the handle. Nothing is called back after this. No thread may be using
 * the handle, or use it later, so first unregister whatever calls riftdoor_moved.
 */
void riftdoor_stop(riftdoor *);

#ifdef __cplusplus
}
#endif

#endif
