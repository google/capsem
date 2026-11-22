//! Run against the disposable stopped-workspace Ironbank fixture.

use capsem_sdk::{CreateOptions, DiagnosticOptions, Error, Hypervisor, TriageOptions, VmSelector};

async fn cold_lifecycle(hv: &Hypervisor, id: String, action: &str) -> Result<(), Box<dyn std::error::Error>> {
    let vm = hv.vm(VmSelector::Id(id))?;
    let target = match action {
        "start" => vm.start().await?.id,
        "resume" => vm.resume().await?.id,
        "clone" => {
            let clone = hv
                .create(CreateOptions {
                    from: Some(std::env::var("SDK_COLD_SOURCE_NAME")?),
                    name: Some(std::env::var("SDK_COLD_TARGET_NAME")?),
                    memory: Some(std::env::var("SDK_COLD_MEMORY_GIB")?.parse()?),
                    cpus: Some(std::env::var("SDK_COLD_CPUS")?.parse()?),
                    ..Default::default()
                })
                .await?;
            clone.id().ok_or("clone SDK handle has no ID")?.to_owned()
        }
        _ => return Err(format!("unknown cold lifecycle action {action}").into()),
    };
    println!("{target}");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SDK_GATEWAY_URL")?;
    let token = std::env::var("SDK_GATEWAY_TOKEN")?;
    let id = std::env::var("SDK_VM_ID")?;
    if let Some(action) = std::env::args().nth(1) {
        return cold_lifecycle(&Hypervisor::new(&url, &token)?, id, &action).await;
    }
    let local = Hypervisor::local()?;
    assert!(local.list().await?.sandboxes.iter().any(|vm| vm.id == id));
    println!("SDK_LOCAL_DISCOVERY_OK");
    let denied = Hypervisor::new(&url, "incorrect-token")?;
    assert!(matches!(denied.list().await, Err(Error::Http { status: 401, .. })));
    let hv = Hypervisor::new(&url, &token)?;
    assert!(!hv.info().await?.gateway_version.is_empty());
    hv.debug()
        .panics(DiagnosticOptions {
            limit: Some(2),
            ..Default::default()
        })
        .await?;
    hv.debug()
        .triage(TriageOptions {
            since: Some("1h".into()),
            limit: Some(2),
            ..Default::default()
        })
        .await?;
    assert!(hv.list().await?.sandboxes.iter().any(|vm| vm.id == id));
    let vm = hv.vm(VmSelector::Name("route-workspace".into()))?;
    assert!(vm
        .files()
        .list("", None)
        .await?
        .entries
        .iter()
        .any(|entry| entry.name == "created.txt"));
    assert_eq!(vm.id(), Some(id.as_str()));
    assert!(matches!(vm.mcps().await, Err(Error::Http { status: 404, body })
        if serde_json::from_slice::<serde_json::Value>(&body)?["vm_id"] == id));
    assert!(
        matches!(vm.files().read("/root/created.txt").await, Err(Error::Http { status: 409, body })
        if String::from_utf8_lossy(&body).contains("running sandbox security ledger"))
    );
    assert!(
        matches!(vm.files().write("/root/refused.txt", vec![1]).await, Err(Error::Http { status: 409, body })
        if String::from_utf8_lossy(&body).contains("running sandbox security ledger"))
    );
    assert!(!vm
        .files()
        .list("", None)
        .await?
        .entries
        .iter()
        .any(|entry| entry.name == "refused.txt"));
    assert_eq!(hv.vm(VmSelector::Id(id.clone()))?.id(), Some(id.as_str()));
    println!("BRAAVOS_SDK_ACCEPTANCE_OK");
    Ok(())
}
