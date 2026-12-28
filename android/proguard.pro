# Called from src/main/jni/riftdoor.c by name.
-keepclassmembers class com.riftdoor.Tunnel { int configure(byte[]); int stopped(byte[]); }
