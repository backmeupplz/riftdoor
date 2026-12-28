/*
 * include/riftdoor.h for Kotlin: Native.kt calls these, and they call the Tunnel back. Text goes as bytes of UTF-8 both
 * ways, since JNI's own strings are in another encoding.
 */
#include <jni.h>
#include <stdlib.h>
#include <string.h>

#include "riftdoor.h"

struct tunnel {
    JavaVM *vm;
    jobject app;
    jmethodID configure, stopped;
    riftdoor *running;
};

static char *text(JNIEnv *env, jbyteArray b) {
    jsize n = b ? (*env)->GetArrayLength(env, b) : 0;
    char *s = b ? calloc((size_t)n + 1, 1) : NULL;
    if (s) (*env)->GetByteArrayRegion(env, b, 0, n, (jbyte *)s);
    return s;
}

static jbyteArray bytes(JNIEnv *env, const char *s) {
    jsize n = (jsize)strlen(s);
    jbyteArray b = (*env)->NewByteArray(env, n);
    if (b) (*env)->SetByteArrayRegion(env, b, 0, n, (const jbyte *)s);
    return b;
}

/* On Riftdoor's thread, which Java knows only for the length of the call. */
static int tell(struct tunnel *t, jmethodID what, const char *s) {
    JNIEnv *env;
    if ((*t->vm)->AttachCurrentThread(t->vm, &env, NULL) != JNI_OK) return -1;
    jbyteArray b = bytes(env, s);
    int answer = b ? (*env)->CallIntMethod(env, t->app, what, b) : -1;
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ExceptionDescribe(env);
        (*env)->ExceptionClear(env);
        answer = -1;
    }
    (*t->vm)->DetachCurrentThread(t->vm);
    return answer;
}

static int configure(void *t, const char *settings) { return tell(t, ((struct tunnel *)t)->configure, settings); }
static void stopped(void *t, const char *why) { tell(t, ((struct tunnel *)t)->stopped, why); }

JNIEXPORT jbyteArray JNICALL Java_com_riftdoor_Native_call(JNIEnv *env, jclass c, jbyteArray dir, jbyteArray command) {
    (void)c;
    char *d = text(env, dir), *what = text(env, command);
    char *answer = riftdoor_call(d, what);
    jbyteArray b = bytes(env, answer);
    riftdoor_free(answer);
    free(what);
    free(d);
    return b;
}

JNIEXPORT jlong JNICALL Java_com_riftdoor_Native_start(JNIEnv *env, jclass c, jbyteArray dir, jobject app) {
    (void)c;
    struct tunnel *t = calloc(1, sizeof *t);
    if (!t) return 0;
    jclass its = (*env)->GetObjectClass(env, app);
    t->configure = (*env)->GetMethodID(env, its, "configure", "([B)I");
    t->stopped = t->configure ? (*env)->GetMethodID(env, its, "stopped", "([B)I") : NULL;
    if (t->stopped && (*env)->GetJavaVM(env, &t->vm) == JNI_OK && (t->app = (*env)->NewGlobalRef(env, app))) {
        char *d = text(env, dir);
        t->running = riftdoor_start(d, configure, stopped, t);
        free(d);
        if (t->running) return (jlong)(intptr_t)t;
        (*env)->DeleteGlobalRef(env, t->app);
    }
    free(t);
    return 0;
}

JNIEXPORT void JNICALL Java_com_riftdoor_Native_changed(JNIEnv *env, jclass c, jlong t) {
    (void)env, (void)c;
    riftdoor_changed(((struct tunnel *)(intptr_t)t)->running);
}

JNIEXPORT void JNICALL Java_com_riftdoor_Native_moved(JNIEnv *env, jclass c, jlong t, jbyteArray resolvers) {
    (void)c;
    char *r = text(env, resolvers);
    riftdoor_moved(((struct tunnel *)(intptr_t)t)->running, r);
    free(r);
}

JNIEXPORT void JNICALL Java_com_riftdoor_Native_stop(JNIEnv *env, jclass c, jlong handle) {
    (void)c;
    struct tunnel *t = (struct tunnel *)(intptr_t)handle;
    riftdoor_stop(t->running);
    (*env)->DeleteGlobalRef(env, t->app);
    free(t);
}
