# /android-app/app/proguard-rules.pro
-keep class io.aethermesh.optimizer.** { *; }
-keepclasseswithmembernames class * {
    native <methods>;
}
