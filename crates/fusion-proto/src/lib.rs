//! Protocol Buffers and message types shared by Fusion components.

pub mod v1 {
    // Generated code: a job submission is much larger than a cancellation
    // since it can carry a compilation unit; boxing it would change the
    // generated API for no measurable gain (one command at a time).
    #![allow(clippy::large_enum_variant)]
    tonic::include_proto!("fusion.v1");
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::v1::{JobLimits, JobRequirements, JobSubmit};

    #[test]
    fn requirements_survive_encoding() {
        let submit = JobSubmit {
            job_id: "j".to_owned(),
            job_type: "echo".to_owned(),
            limits: Some(JobLimits {
                cpu_millicores: Some(500),
                ..JobLimits::default()
            }),
            requirements: Some(JobRequirements {
                min_logical_cpus: Some(4),
                min_available_memory_bytes: Some(4 << 30),
                architectures: vec!["x86_64".to_owned(), "aarch64".to_owned()],
            }),
            ..JobSubmit::default()
        };
        let decoded = JobSubmit::decode(submit.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(decoded, submit);
    }

    #[test]
    fn protocol_2_messages_decode_without_compilation_fields() {
        use super::v1::{JobComplete, NodeRegister};
        // What a protocol 2 Worker and Master send: no unit, no object.
        let register = NodeRegister {
            node_id: "n".to_owned(),
            node_name: "w".to_owned(),
            protocol_version: "2".to_owned(),
            ..NodeRegister::default()
        };
        let decoded = NodeRegister::decode(register.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(decoded.compile, None);
        let complete = JobComplete {
            job_id: "j".to_owned(),
            ..JobComplete::default()
        };
        let decoded = JobComplete::decode(complete.encode_to_vec().as_slice()).expect("decode");
        assert!(decoded.object_zstd.is_empty() && decoded.diagnostics.is_empty());
        let submit = JobSubmit {
            job_id: "j".to_owned(),
            ..JobSubmit::default()
        };
        assert_eq!(
            JobSubmit::decode(submit.encode_to_vec().as_slice())
                .expect("decode")
                .compile,
            None
        );
    }

    #[test]
    fn messages_without_requirements_decode_as_none() {
        // What a Master from before requirements existed sends.
        let old = JobSubmit {
            job_id: "j".to_owned(),
            job_type: "echo".to_owned(),
            ..JobSubmit::default()
        };
        let decoded = JobSubmit::decode(old.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(decoded.requirements, None);
        assert!(decoded.sheet.is_empty());
    }
}
