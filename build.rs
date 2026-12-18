fn main() {
    println!("cargo:rerun-if-changed=Blockscope.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    winresource::WindowsResource::new()
        .set_icon("Blockscope.ico")
        .set("FileDescription", "Blockscope — Disk usage analyzer")
        .set("ProductName", "Blockscope")
        .set("OriginalFilename", "Blockscope.exe")
        .set("CompanyName", "ablach-dev")
        .set_manifest(r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
          <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
            <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
          </requestedPrivileges></security></trustInfo>
          <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
            <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
            <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
          </windowsSettings></application>
        </assembly>"#)
        .compile().expect("compile Windows application resources");
}
