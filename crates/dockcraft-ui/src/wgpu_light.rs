//! Réglages de wgpu pour un Dock économe. wgpu n'est que le moteur de secours (glow est le défaut), mais autant
//! qu'il pèse le moins possible : un Dock n'a besoin ni du GPU le plus puissant, ni de tous les moteurs graphiques
//! que la machine sait charger.
//!
//! Les variables d'environnement de wgpu (`WGPU_POWER_PREF`, `WGPU_BACKEND`) restent prioritaires, pour pouvoir
//! comparer sans recompiler.

use std::sync::Arc;

use eframe::{egui_wgpu, wgpu};

/// À passer à `NativeOptions::wgpu_options`.
pub fn configuration() -> egui_wgpu::WgpuConfiguration {
    let mut config = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        // 1. Le GPU économe. Par défaut egui-wgpu demande le plus performant : sur un portable à carte dédiée, un
        //    simple Dock la réveille et charge son pilote (mémoire, batterie).
        if std::env::var_os("WGPU_POWER_PREF").is_none() {
            setup.power_preference = wgpu::PowerPreference::LowPower;
        }

        // 2. Un seul moteur graphique sous Windows : DX12 est toujours là, alors que charger aussi Vulkan fait lire
        //    le chargeur Vulkan et les pilotes de chaque carte installée.
        #[cfg(windows)]
        {
            if std::env::var_os("WGPU_BACKEND").is_none() {
                setup.instance_descriptor.backends = wgpu::Backends::DX12;
            }
        }

        // 3. Allocateur de mémoire GPU : privilégier la sobriété plutôt que les gros blocs pré-alloués.
        let base = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = base(adapter);
            descriptor.memory_hints = wgpu::MemoryHints::MemoryUsage;
            descriptor
        });
    }
    config
}
