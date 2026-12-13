pub struct CompilerConfig {
    pub java_version: u32,
    /// Use the installed JDK's APIs, as javac -source/-target do, instead of
    /// restricting platform APIs to java_version as javac --release does.
    pub use_host_platform: bool,
    pub output_dir: String,
    pub classpath: Vec<String>,
    pub source_files: Vec<String>,
    /// Packages present on the source path, without loading or compiling their types.
    pub source_packages: Vec<String>,
    /// Reserved request for incremental compilation. Currently performs a full
    /// compile until cached outputs can prove their complete compiler profile.
    pub incremental: bool,
    /// Emit local-variable debug tables, as javac does with `-g`.
    /// SourceFile and LineNumberTable remain enabled independently.
    pub debug_locals: bool,
    /// Retain source parameter names in MethodParameters, independently of debug tables.
    pub emit_parameter_names: bool,
}

impl CompilerConfig {
    pub fn new() -> Self {
        Self {
            java_version: 21,
            use_host_platform: false,
            output_dir: ".".to_string(),
            classpath: Vec::new(),
            source_files: Vec::new(),
            source_packages: Vec::new(),
            incremental: false,
            debug_locals: false,
            emit_parameter_names: false,
        }
    }
}

impl Default for CompilerConfig {
    fn default() -> Self {
        Self::new()
    }
}
