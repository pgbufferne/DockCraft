fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("../../assets/dockcraft.ico");
        res.compile().expect("échec de la compilation des ressources Windows");
    }
}
