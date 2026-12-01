def notifyInbox(String result) {
    withEnv(["CI_RESULT=${result}"]) {
        sh '''
            notifier="$JENKINS_HOME/librarian-ci/xtask"
            if [ -x "$notifier" ]; then
                "$notifier" notify "$CI_RESULT" "$BRANCH_NAME"
            else
                cargo xtask notify "$CI_RESULT" "$BRANCH_NAME"
            fi
        '''
    }
}

pipeline {
    agent any
    options {
        skipDefaultCheckout()
        disableConcurrentBuilds()
    }
    triggers {
        pollSCM('H/5 * * * *')
    }
    stages {
        stage('체크아웃') {
            steps {
                script {
                    env.CI_STAGE = env.STAGE_NAME
                    env.CI_COMMIT = checkout(scm).GIT_COMMIT
                    env.CI_OUTPUT = "${pwd(tmp: true)}/librarian-ci-${env.BUILD_NUMBER}"
                    env.CARGO_TARGET_DIR = "${env.CI_OUTPUT}/target"
                }
            }
        }
        stage('리눅스 정적 빌드') {
            steps {
                script { env.CI_STAGE = env.STAGE_NAME }
                sh 'cargo xtask build linux "$CI_OUTPUT/assets"'
            }
        }
        stage('윈도우 교차 빌드') {
            steps {
                script { env.CI_STAGE = env.STAGE_NAME }
                sh 'cargo xtask build windows "$CI_OUTPUT/assets"'
            }
        }
        stage('가짜 모델 자격 시험') {
            steps {
                script { env.CI_STAGE = env.STAGE_NAME }
                sh 'cargo xtask trial fake "$CI_OUTPUT/assets/wiki-linux-x86_64"'
            }
        }
        stage('알림 도구 설치') {
            steps {
                script { env.CI_STAGE = env.STAGE_NAME }
                sh 'cargo xtask install-notifier'
            }
        }
        stage('배포') {
            when {
                allOf {
                    branch pattern: 'main', comparator: 'EQUALS'
                    not { buildingTag() }
                    not { changeRequest() }
                }
            }
            steps {
                script { env.CI_STAGE = env.STAGE_NAME }
                withCredentials([usernamePassword(credentialsId: 'github-librarian-token', usernameVariable: 'GH_USER', passwordVariable: 'GH_TOKEN')]) {
                    sh 'unset GH_USER; cargo xtask publish "$CI_OUTPUT/assets"'
                }
            }
        }
    }
    post {
        failure { script { notifyInbox('failure') } }
        success { script { notifyInbox('success') } }
        cleanup {
            script {
                if (env.CI_OUTPUT) {
                    dir(env.CI_OUTPUT) { deleteDir() }
                }
            }
        }
    }
}
