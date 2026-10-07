use crate::{Applied, Drift, EditError};
use kenari_plan::Edit;
use serde_json::Value;

pub(crate) fn apply(_: &str, _: &[Edit]) -> Result<(String, Applied), EditError> {
    unimplemented!()
}
pub(crate) fn revert(_: &str, _: &Applied) -> Result<String, EditError> {
    unimplemented!()
}
pub(crate) fn drifted(_: &str, _: &Applied) -> Result<Vec<Drift>, EditError> {
    unimplemented!()
}
pub(crate) fn parse(_: &str) -> Result<Value, EditError> {
    unimplemented!()
}
pub(crate) fn render(_: &Value) -> Result<String, EditError> {
    unimplemented!()
}
