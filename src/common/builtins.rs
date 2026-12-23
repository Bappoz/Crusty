/// Cabeçalhos padrão que o programa incluiu. Cada um libera as funções
/// correspondentes; usar uma delas sem o `#include` é erro semântico.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinsLibs {
    pub stdbool: bool,
    pub stdio: bool,
    pub stdlib: bool,
    pub string: bool,
    pub math: bool,
}
