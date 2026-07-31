#[cfg(feature = "http")]
use std::fs;
#[cfg(feature = "http")]
use std::path::PathBuf;



/// Fetching a package needs an HTTP client, so this is only available when the
/// `http` feature is enabled.
#[cfg(not(feature = "http"))]
pub fn install_package(_package_name: &str) -> Result<(), String> {
    Err("this build was compiled without the 'http' feature, so `blaze install` is unavailable".to_string())
}

#[cfg(feature = "http")]
pub fn install_package(package_name: &str) -> Result<(), String> {
    let url = if package_name.starts_with("http://") || package_name.starts_with("https://") {
        package_name.to_string()
    } else {
        let parts: Vec<&str> = package_name.split('/').collect();
        if parts.len() < 2 {
            return Err("Invalid package format. Use 'username/repo' or a direct HTTP URL.".to_string());
        }
        let user = parts[0];
        let repo = parts[1];
        let file = if parts.len() > 2 { parts[2] } else { "init.bl" };
        format!("https://raw.githubusercontent.com/{}/{}/main/{}", user, repo, file)
    };

    println!("Downloading package from {} ...", url);
    
    let agent = ureq::Agent::new_with_defaults();
    let response = agent.get(&url)
        .call()
        .map_err(|e| format!("Failed to fetch package: {}", e))?;
        
    let body = response.into_body().read_to_string()
        .map_err(|e| format!("Failed to read response body: {}", e))?;

    fs::create_dir_all("blaze_packages").map_err(|e| e.to_string())?;

    let filename = url.split('/').next_back().unwrap_or("package.bl");
    let mut file_path = PathBuf::from("blaze_packages");
    
    let save_name = if !package_name.starts_with("http") {
        let parts: Vec<&str> = package_name.split('/').collect();
        format!("{}.bl", parts[1])
    } else {
        filename.to_string()
    };
    
    file_path.push(save_name);
    fs::write(&file_path, body).map_err(|e| e.to_string())?;
    
    println!("Successfully installed package to {}", file_path.to_string_lossy());
    Ok(())
}
